// 流程页：有哪些流程、这一次跑到哪了。真正跑的是 agent-runtime 的 WorkflowRunner，助手进程转，界面只显示
// （docs/编排流程.md）。
import type { Problem } from "./problem";

/** 一次流程最多请求模型这么多次：运行时定的，界面拿它当格子的上限 */
export const MAX_REQUESTS = 500;

export interface WorkflowLimitsView {
  /** 模型请求次数 */
  steps: number;
  /** 输入加输出 */
  tokens: number;
  /** 美元；没写就不限 */
  cost?: number;
}

export type WorkflowAction =
  | { do: "load" }
  /** 照填的入参看一遍：能不能跑，每一步用哪个模型 */
  | { do: "check"; id: string; inputs: Record<string, string> }
  /** `digest`：项目带来的流程，用户看过、同意的是哪一份 */
  | {
      do: "start";
      id: string;
      inputs: Record<string, string>;
      /** 用户这一次改过的上限；没改就照文件 */
      limits?: Partial<WorkflowLimitsView>;
      digest?: string;
    }
  /** 打开上次没跑完的；打开后停着，`continue` 才接着跑 */
  | { do: "resume"; runId: string; digest?: string }
  /** 没跑完的不要了 */
  | { do: "forget"; runId: string }
  | { do: "continue" }
  | { do: "pause" }
  | { do: "cancel" }
  /** `asked` 是看到问题时那一步的 `runs`：问过以后上游重做了，旧回答不算数 */
  | { do: "answer"; step: string; asked: number; choice: "approve" | "redo"; note: string }
  | { do: "retry"; step: string }
  | { do: "raise"; limits: Partial<WorkflowLimitsView> };

export interface WorkflowProblemView {
  message: string;
  line?: number;
  step?: string;
  /** 真：这样跑不了。假：能跑，但该知道 */
  blocking: boolean;
}

/** 一步要做什么 */
export interface WorkflowStepPlan {
  id: string;
  /** 给人看的名字；没写就用 `id` */
  label?: string;
  kind: "role" | "confirm";
  /** 交代的事，或者要问用户的话 */
  text: string;
  needs: string[];
  redo?: { step: string; times: number };
  role?: string;
  /** 怎样算过：`review` 或工具的全名 */
  pass?: string[];
  /** 能不能改工程；角色找不到时没有 */
  mayWrite?: boolean;
  /** 核对过才有：实际用的模型 `provider/model` */
  runsOn?: string;
}

/** 一个流程文件，写错的也在 */
export interface WorkflowListed {
  /** 文件名去掉 `.yaml` */
  id: string;
  source: "project" | "user";
  file: string;
  name: string;
  description: string;
  /** `model`：有步骤拿它当模型用 */
  inputs: { name: string; label?: string; default?: string; required: boolean; model?: true }[];
  limits: WorkflowLimitsView;
  steps: WorkflowStepPlan[];
  problems: WorkflowProblemView[];
  /** 项目带来的、用户还没同意过现在这一份：同意时把它带上 */
  approval?: string;
}

/** 一步里的一次工具调用 */
export interface WorkflowCall {
  name: string;
  /** 工具给自己起的名字 */
  title?: string;
  state: "running" | "done" | "error" | "blocked";
}

export interface WorkflowStepNow extends WorkflowStepPlan {
  /** `dropped`：整个流程不跑了，这一步没做，或者做到一半 */
  status:
    | "waiting"
    | "running"
    | "asking"
    | "done"
    | "not_passed"
    | "untaken"
    | "failed"
    | "outdated"
    | "dropped";
  /** 第几次做；要确认的一步是第几次问 */
  runs: number;
  /** 在跑的这一次从什么时候起（毫秒时间戳） */
  since?: number;
  /** 做到一半停下的，接着跑时从头做这一步 */
  cut?: true;
  why?: string;
  /** 出错时对方的原话，放进「技术细节」 */
  detail?: string;
  /** 这一次要改的：检查查出的问题，或用户退回时写的话 */
  feedback?: string;
  result?: { text: string; links: { uri: string; mimeType?: string }[] };
  /** 做完了，而且每一项检查宿主都记了「通过」；只是跑成了的不算 */
  passed?: true;
  requests: number;
  tokens: number;
  /** 这一次的工具调用，太多时只留后面的 */
  calls: WorkflowCall[];
}

export interface WorkflowRunNow {
  runId: string;
  name: string;
  status: "running" | "paused" | "completed" | "cancelled";
  paused?: {
    reason: "confirm" | "person" | "closed" | "budget" | "failed" | "not_passed" | "host";
    message: string;
  };
  limits: WorkflowLimitsView;
  /** `cost` 只在限了花费时有：不限的不去查标价，算不出来 */
  spent: { requests: number; tokens: number; cost?: number };
  /** 退回过几轮，按退回到哪一步 */
  rounds: { step: string; by: "checks" | "person"; count: number }[];
  steps: WorkflowStepNow[];
  /** 接着跑的：流程文件或角色和开始时不一样了，这一次仍照开始时的流程 */
  changed?: { workflow: boolean; roles: string[] };
}

/** 跑完了，或者不跑了：不能再接着 */
export const isOver = ({ status }: Pick<WorkflowRunNow, "status">): boolean =>
  status === "completed" || status === "cancelled";

export interface WorkflowsState {
  listed: WorkflowListed[];
  /** 没有列出来的文件和原因 */
  skipped: { file: string; message: string }[];
  /** 项目里有流程，但项目没有信任，所以没读 */
  projectOff: boolean;
  unfinished: { runId: string; id: string; startedAt: string }[];
  /** 最近一次核对、开始或打开的结果；`approval` 在就是要用户先看过这份再同意 */
  checked?: {
    /** 流程的 id 或没跑完那次的 runId */
    of: string;
    problems: WorkflowProblemView[];
    steps?: WorkflowStepPlan[];
    limits?: WorkflowLimitsView;
    approval?: string;
  };
  run?: WorkflowRunNow;
  /** 从点了开始（核对的那一会儿也算）到停下：这段时间助手不接话 */
  busy?: true;
  /** 上一个动作没做成的原因 */
  failed?: Problem;
}

/** 不跑了以后的样子：还没做完的那几步不再等，也不再问 */
export const dropped = (run: WorkflowRunNow): WorkflowRunNow => ({
  ...run,
  status: "cancelled",
  steps: run.steps.map((step) =>
    ["waiting", "running", "asking", "outdated"].includes(step.status)
      ? { ...step, status: "dropped" }
      : step,
  ),
});

/** 流程的编号就是文件名，中文也行；只用来和列出来的比，不拼路径 */
const WORKFLOW_ID = /^[^/\\\p{Cc}]{1,64}$/u;
const STEP_ID = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$/;
const RUN_ID = /^[0-9a-f-]{36}$/;
const DIGEST = /^[0-9a-f]{64}$/;
const MAX_INPUTS = 50;
const MAX_TEXT_CHARS = 20_000;

function parseLimits(value: unknown): Partial<WorkflowLimitsView> | undefined {
  const limits = Object.entries((value ?? {}) as object).filter(([name]) =>
    ["steps", "tokens", "cost"].includes(name),
  );
  const usable = limits.length > 0 && limits.every(([, n]) => typeof n === "number" && Number.isFinite(n));
  return usable ? Object.fromEntries(limits) : undefined;
}

/** 界面传来的不可信：逐个核对，多带的字段不透传 */
export function parseWorkflowAction(value: unknown): WorkflowAction | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const v = value as Record<string, unknown>;
  const is = (x: unknown, form: RegExp): x is string => typeof x === "string" && form.test(x);
  const short = (x: unknown): x is string => typeof x === "string" && x.length <= MAX_TEXT_CHARS;
  if (v.digest !== undefined && !is(v.digest, DIGEST)) return undefined;
  const digest = v.digest === undefined ? {} : { digest: v.digest };
  switch (v.do) {
    case "load":
    case "continue":
    case "pause":
    case "cancel":
      return { do: v.do };
    case "check":
    case "start": {
      if (!is(v.id, WORKFLOW_ID) || typeof v.inputs !== "object" || v.inputs === null) return undefined;
      const inputs = Object.entries(v.inputs);
      if (inputs.length > MAX_INPUTS || !inputs.every((i): i is [string, string] => i.every(short)))
        return undefined;
      const filled = { id: v.id, inputs: Object.fromEntries(inputs) };
      if (v.do === "check") return { do: v.do, ...filled };
      if (v.limits === undefined) return { do: v.do, ...filled, ...digest };
      const limits = parseLimits(v.limits);
      return limits && { do: v.do, ...filled, limits, ...digest };
    }
    case "resume":
      return is(v.runId, RUN_ID) ? { do: v.do, runId: v.runId, ...digest } : undefined;
    case "forget":
      return is(v.runId, RUN_ID) ? { do: v.do, runId: v.runId } : undefined;
    case "retry":
      return is(v.step, STEP_ID) ? { do: v.do, step: v.step } : undefined;
    case "answer": {
      const { step, asked, choice, note } = v;
      const known = choice === "approve" || choice === "redo";
      return is(step, STEP_ID) && Number.isInteger(asked) && known && short(note)
        ? { do: v.do, step, asked: asked as number, choice, note }
        : undefined;
    }
    case "raise": {
      const limits = parseLimits(v.limits);
      return limits && { do: v.do, limits };
    }
    default:
      return undefined;
  }
}
