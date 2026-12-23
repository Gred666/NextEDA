// 第一次使用的指引：还差哪几步、每一步一句话说明和能点的下一步。纯函数，不碰界面，好单测。
// 数据都是现成的：设置页的密钥状态、打开的项目、宿主连接状态、Worker 报上来的嘉立创检查结果（`jlceda_probe`）。

import type { EdaStatus } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { ProjectView } from "../../shared/project";
import {
  FIRST_RUN_PROVIDERS,
  type FirstRunProvider,
  PROVIDER_IDS,
  PROVIDER_LABELS,
  type ProviderId,
  type SettingsView,
} from "../../shared/settings";
import type { HostView } from "../board/labels";
import type { MarkKind } from "../Mark";

/** 官方下载页（嘉立创EDA 专业版，国内版） */
export const EDA_DOWNLOAD_URL = "https://lceda.cn/page/download";

export type GuideActionId =
  | "open-settings"
  | "switch-provider"
  | "open-project"
  | "authorize"
  | "recheck"
  | "download"
  | "dismiss-eda";

export interface GuideAction {
  id: GuideActionId;
  label: string;
  primary?: boolean;
}

export interface GuideStep {
  id: "key" | "project" | "eda";
  title: string;
  mark: MarkKind;
  /** 一句话：现在怎么样、为什么要紧 */
  text: string;
  actions: GuideAction[];
  /** 这一步已经没事了（不用提示） */
  done: boolean;
  /** 错误的原话，收在「技术细节」里 */
  detail?: string;
  /** 一家密钥都没有：这一步里选厂商、填密钥 */
  choose?: true;
  /** 「改用」按钮指的那一家 */
  switchTo?: FirstRunProvider;
}

export interface GuideInput {
  settings: SettingsView | null;
  project: ProjectView | null;
  host: HostView;
  eda: EdaStatus | null;
  /** 用户选了「不用嘉立创」：嘉立创这一步不再提示 */
  edaDismissed: boolean;
}

const act = (id: GuideActionId, label: string, primary = false): GuideAction => ({
  id,
  label,
  ...(primary ? { primary } : {}),
});

function keyStep(view: SettingsView | null): GuideStep {
  const base = { id: "key" as const, title: "模型密钥" };
  if (!view) return { ...base, mark: "progress", text: "正在读取设置…", actions: [], done: true };
  const has = (p: ProviderId) => view.keys[p] || view.envKeys[p];
  const provider = view.settings.lead.provider;
  const name = PROVIDER_LABELS[provider];
  if (has(provider)) return { ...base, mark: "pass", text: `已有 ${name} 的密钥。`, actions: [], done: true };
  const pending = { ...base, mark: "none" as const, done: false };
  // 一家密钥都没有：先选一家，不预设
  if (!PROVIDER_IDS.some(has)) {
    return {
      ...pending,
      title: "选一家模型",
      text: "选哪家就用哪家，填上它的密钥就能说话。密钥只加密保存在这台电脑上。",
      choose: true,
      actions: [act("open-settings", "用别的模型")],
    };
  }
  // 手里有别家的密钥：不催填新的，给一个改用
  const other = FIRST_RUN_PROVIDERS.find(has);
  return {
    ...pending,
    text: `现在选的是 ${name}，还没有它的密钥。`,
    ...(other ? { switchTo: other } : {}),
    actions: [
      ...(other ? [act("switch-provider", `改用 ${PROVIDER_LABELS[other]}`, true)] : []),
      act("open-settings", "打开设置", !other),
    ],
  };
}

function projectStep(project: ProjectView | null): GuideStep {
  const base = { id: "project" as const, title: "项目文件夹" };
  if (!project) return { ...base, mark: "progress", text: "正在读取项目…", actions: [], done: true };
  if (project.dir) return { ...base, mark: "pass", text: "项目已打开。", actions: [], done: true };
  return {
    ...base,
    mark: "none",
    text: "还没有打开项目，助手读不到你的工程文件。",
    actions: [act("open-project", "选项目文件夹", true)],
    done: false,
  };
}

function edaStep(input: GuideInput): GuideStep {
  const base = { id: "eda" as const, title: "嘉立创EDA 专业版" };
  const { project, host, eda } = input;
  const recheck = act("recheck", "重新检查");
  const pending = { ...base, mark: "none" as const, done: false };
  if (!project?.dir) {
    return { ...pending, text: "打开项目后，这里会检查你装没装嘉立创EDA 专业版。", actions: [] };
  }
  if (host.state === "none") {
    return { ...pending, text: "没有找到读取工程的程序，检查不了嘉立创EDA 专业版。", actions: [] };
  }
  if (host.state === "failed") {
    return { ...pending, mark: "fail", text: "项目没有连上，检查不了嘉立创EDA 专业版。", actions: [] };
  }
  if (host.state === "stopped") {
    // 上面已经有「助手进程意外退出 · 重新启动」那一块，这里不再说第二遍
    return { ...pending, text: "助手已退出，检查不了嘉立创EDA 专业版。", actions: [], done: true };
  }
  if (!eda || eda.state === "idle") {
    return { ...base, mark: "progress", text: "正在检查嘉立创EDA 专业版…", actions: [], done: false };
  }
  switch (eda.state) {
    case "checking":
      return {
        ...base,
        mark: "progress",
        text: "正在检查嘉立创EDA 专业版。第一次可能要等一两分钟。",
        actions: [],
        done: false,
      };
    case "ready":
      return {
        ...base,
        mark: "pass",
        text: `嘉立创EDA 专业版 ${eda.build}，版本认识${eda.warning ? "（比验证过的新，接口比对没发现问题）" : ""}。`,
        actions: [],
        done: true,
      };
    case "not_installed":
      return {
        ...pending,
        text: "没找到嘉立创EDA 专业版。装好以后点「重新检查」；不用它的话，助手仍能读你的工程文件，只是不能读写嘉立创里的工程。",
        actions: [act("download", "下载嘉立创EDA", true), recheck, act("dismiss-eda", "我不用嘉立创")],
      };
    case "unsupported":
      return {
        ...pending,
        mark: "fail",
        text: `你装的${eda.build ? `是 ${eda.build}` : "这个"}版本，NextEDA 还没有验证过，所以不会用它改你的工程。换成已验证的版本后点「重新检查」。`,
        actions: [recheck, act("dismiss-eda", "先不管")],
      };
    case "needs_authorization":
      // 只读项目也能授权：宿主把钉住表放在应用缓存里，不写进项目（docs/工程宿主.md「零侵入只读模式」）。
      // 但两种模式的钉住表是分开的，信任之后还要再授权一次，所以要先说清楚
      return {
        ...pending,
        text: project.trusted
          ? "嘉立创插件还没有经你授权。授权后助手才能读写嘉立创工程；会先在对话里给你看插件要用的工具。"
          : "嘉立创插件还没有经你授权。只读项目里也能授权，只记在这台电脑上、不写进项目；以后信任这个项目，要再授权一次。",
        actions: [act("authorize", "授权嘉立创插件", true)],
      };
    case "authorizing":
      // 在等人回答，不是在等机器：指引要留着，别因为「只剩进行中」而消失
      return {
        ...base,
        mark: "none",
        text: "授权卡已经发到下面的对话里，等你回答。",
        actions: [],
        done: false,
      };
    case "plugin_missing":
      return {
        ...pending,
        mark: "fail",
        text: "这份安装里没有嘉立创插件，检查不了。请重新安装。",
        actions: [],
      };
    case "failed": {
      const { text, detail } = explainProblem(eda.message);
      return {
        ...pending,
        mark: "fail",
        text: `检查嘉立创EDA 专业版没有成功：${text}`,
        ...(detail !== undefined ? { detail } : {}),
        actions: [recheck],
      };
    }
  }
}

/**
 * 三步：密钥、项目、嘉立创。有一步要用户做点什么，三步都列出来（做完的打勾，让人知道进度）；
 * 都没事，或只剩「正在检查」，返回空数组，指引整块不显示。选了「不用嘉立创」的，嘉立创那一步不列。
 */
export function guideSteps(input: GuideInput): GuideStep[] {
  const steps = [keyStep(input.settings), projectStep(input.project)];
  if (!input.edaDismissed) steps.push(edaStep(input));
  return steps.some((s) => !s.done && s.mark !== "progress") ? steps : [];
}
