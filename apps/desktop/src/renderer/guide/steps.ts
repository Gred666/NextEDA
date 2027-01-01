// 第一次使用的指引：还差哪几步、每一步一句话说明和能点的下一步。纯函数，不碰界面，好单测。
// 数据都是现成的：设置页的密钥状态、打开的项目、看板里的插件。

import type { BoardPlugin } from "../../shared/agent-protocol";
import type { ProjectView } from "../../shared/project";
import type { SettingsView } from "../../shared/settings";
import { PROVIDER_LABELS } from "../../shared/settings";

export type GuideActionId = "open-settings" | "open-project" | "show-plugins" | "dismiss-plugins";

export interface GuideStep {
  id: "key" | "project" | "plugins";
  title: string;
  /** 一句话：现在怎么样、为什么要紧 */
  text: string;
  /** 第一个是主要的 */
  actions: { id: GuideActionId; label: string }[];
}

export interface GuideInput {
  settings: SettingsView | null;
  project: ProjectView | null;
  /** 还没读到时是 null */
  plugins: readonly BoardPlugin[] | null;
  /** 用户选了「先不管」 */
  pluginsDismissed: boolean;
}

function keyStep({ settings }: GuideInput): GuideStep | null {
  const provider = settings?.settings.lead.provider;
  if (!provider || settings.keys[provider] || settings.envKeys[provider]) return null;
  return {
    id: "key",
    title: "模型密钥",
    text: `还没有 ${PROVIDER_LABELS[provider]} 的密钥，助手没法回答。密钥只加密保存在这台电脑上。`,
    actions: [{ id: "open-settings", label: "填写密钥" }],
  };
}

function projectStep({ project }: GuideInput): GuideStep | null {
  if (!project || project.dir) return null;
  return {
    id: "project",
    title: "项目文件夹",
    text: "还没有打开项目，助手读不到你的工程文件。",
    actions: [{ id: "open-project", label: "选项目文件夹" }],
  };
}

/** 能跑的插件一个都没授权时才提；授权过一个，用户就知道在哪了 */
function pluginsStep({ project, plugins, pluginsDismissed }: GuideInput): GuideStep | null {
  const runnable = plugins?.filter((p) => p.authorized !== undefined) ?? [];
  if (pluginsDismissed || runnable.length === 0 || runnable.some((p) => p.authorized)) return null;
  // 只读和信任两种状态的授权分开记（docs/工程宿主.md「零侵入只读模式」），要先说清楚
  const readonly = project?.trusted ? "" : "只读项目里也能授权，不写进项目；以后信任这个项目，要再授权一次。";
  return {
    id: "plugins",
    title: "插件",
    text: `有 ${runnable.length} 个插件还没经你授权，画图、检查这些事助手还做不了。${readonly}`,
    actions: [
      { id: "show-plugins", label: "去授权" },
      { id: "dismiss-plugins", label: "先不管" },
    ],
  };
}

/** 还差的步骤，按先后。都没事是空的，指引整块不显示 */
export const guideSteps = (input: GuideInput): GuideStep[] =>
  [keyStep(input), projectStep(input), pluginsStep(input)].filter((step) => step !== null);
