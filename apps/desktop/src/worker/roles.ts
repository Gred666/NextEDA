// 角色（子 Agent）：自带的，加上用户自己写的和项目带的文件（#546）。文件怎么写见 docs/怎么写一个角色.md。
import { existsSync } from "node:fs";
import { homedir, userInfo } from "node:os";
import { isAbsolute, join, relative, resolve, sep } from "node:path";
import {
  AgentProfileRegistry,
  LOCAL_EXEC_TOOL_NAME,
  type ModelRouter,
  OPEN_IMAGE_TOOL_NAME,
  type ProviderRegistry,
  parseModelSpec,
  READ_RUN_FILE_TOOL_NAME,
  READ_TOOL_OUTPUT_TOOL_NAME,
  SUBMIT_REVIEW_TOOL_NAME,
} from "@nexteda/agent-runtime";
import type { RolesReport } from "../shared/agent-protocol";
import { PROVIDER_IDS } from "../shared/settings";

type Env = Readonly<Record<string, string | undefined>>;

const LOCAL_TOOLS = [
  LOCAL_EXEC_TOOL_NAME,
  READ_TOOL_OUTPUT_TOOL_NAME,
  OPEN_IMAGE_TOOL_NAME,
  READ_RUN_FILE_TOOL_NAME,
];

/** 用户数据目录，和宿主用的是同一个（crates/host/src/data_dir.rs 的 default_data_dir），护栏保护的也是它 */
export function userDataDir(env: Env): string | undefined {
  const chosen = env.NEXTEDA_DATA_DIR?.trim();
  if (chosen) return isAbsolute(chosen) ? chosen : undefined;
  // Windows 上问系统，不看 USERPROFILE：助手的命令能用 setx 改它，让下次读到护栏没保护的文件夹
  if (process.platform === "win32") return join(userInfo().homedir, ".nexteda-data");
  if (process.platform === "darwin") return join(homedir(), "Library/Application Support/NextEDA");
  return join(env.XDG_DATA_HOME || join(homedir(), ".local/share"), "nexteda");
}

/**
 * 只读项目的长结果、长粘贴存在这里，不写进项目。放在用户数据目录，命令碰不到。
 * 项目自己包着数据目录时（比如打开了整个用户文件夹）没有地方能放，就不存。
 */
export function readonlyCacheDir(env: Env, projectDir: string): string | undefined {
  const dataDir = userDataDir(env);
  if (!dataDir) return undefined;
  const cache = join(dataDir, "cache");
  const rel = relative(resolve(projectDir), cache);
  const outside = isAbsolute(rel) || rel === ".." || rel.startsWith(`..${sep}`);
  return outside ? cache : undefined;
}

/**
 * 读出能用的角色和要告诉用户的问题。`trusted` 为假时不读项目里的：项目可能是别人发来的。
 * `hostTools` 是宿主现在有的工具名，没连宿主就不给。
 */
export function loadRoles(options: {
  env: Env;
  projectDir?: string;
  trusted: boolean;
  registry: ProviderRegistry;
  router: ModelRouter;
  hostTools?: readonly string[];
}): { profiles: AgentProfileRegistry; report: RolesReport } {
  const { env, projectDir, trusted, registry, router, hostTools } = options;
  const dataDir = userDataDir(env);
  const projectRoles = projectDir ? join(projectDir, ".nexteda", "agents") : undefined;
  const profiles = AgentProfileRegistry.discover({
    ...(dataDir ? { userDir: join(dataDir, "agents") } : {}),
    ...(projectRoles && trusted ? { projectDir: projectRoles } : {}),
  });
  const known = hostTools && new Set([...hostTools, ...LOCAL_TOOLS]);
  for (const { file, name, model, review, tools = [], disallowedTools = [] } of profiles.list()) {
    if (!file) continue;
    const reason = whyModelUnusable(model, registry, router);
    if (reason) {
      profiles.disable(name, reason);
      continue;
    }
    const missing = known
      ? [...tools.filter((t) => !(review && t === SUBMIT_REVIEW_TOOL_NAME)), ...disallowedTools].filter(
          (t) => !known.has(t),
        )
      : [];
    if (missing.length > 0)
      profiles.note(
        name,
        `现在没有这些工具：${missing.join("、")}。名字写错了，或者带它的插件还没装、没授权。`,
      );
  }
  return {
    profiles,
    report: {
      roles: profiles.list("subagent").map(({ name, description, source, model, readOnly, file }) => {
        const target = router.resolveRoleTarget(name, 0, model);
        return {
          name,
          description,
          source,
          readOnly,
          runsOn: `${target.provider}/${target.model}`,
          ...(file ? { file } : {}),
        };
      }),
      problems: profiles.problems(),
      projectRolesOff: !trusted && projectRoles !== undefined && existsSync(projectRoles),
    },
  };
}

/** 角色写的模型为什么用不了；能用返回 undefined。不换成别的模型去跑：用户指定模型多半就是为了换一家来看 */
function whyModelUnusable(
  model: string,
  registry: ProviderRegistry,
  router: ModelRouter,
): string | undefined {
  if (model === "inherit" || model === "reviewer") return undefined;
  const spec = /\s/.test(model) ? null : parseModelSpec(model);
  if (!spec)
    return `model 写的是「${model}」，读不懂。能写 inherit（和主程一样）、reviewer（设置里的复核模型），或者「厂商/模型名」，例如 deepseek/deepseek-flash。`;
  if (spec.model.includes("#"))
    return `model 写的是「${model}」，# 后面不是认识的思考档位。去掉 # 和后面的字就用默认档位。`;
  if (!registry.get(spec.provider))
    return `没有「${spec.provider}」这个厂商。能写的有 ${PROVIDER_IDS.join("、")}；custom 要先在设置里填自定义端点。`;
  if (!router.canReach(spec.provider))
    return `「${spec.provider}」还没有密钥，这个角色先不能用。到设置里填上，或者把 model 换成已经配好的。`;
  return undefined;
}
