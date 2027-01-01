// 流程页上写的话：步骤叫什么、谁来做、到哪一步了。纯函数，好单测。
import { modelLabel } from "../../shared/settings";
import type {
  WorkflowListed,
  WorkflowProblemView,
  WorkflowRunNow,
  WorkflowStepNow,
  WorkflowStepPlan,
  WorkflowsState,
} from "../../shared/workflows";
import { spent } from "../chat/tool-summary";
import type { MarkKind } from "../Mark";

export interface Said {
  mark: MarkKind;
  text: string;
}

type Named = Pick<WorkflowStepPlan, "id" | "label">;
export const stepName = ({ id, label }: Named): string => label ?? id;

const nameIn = (steps: readonly Named[], id: string): string =>
  stepName(steps.find((step) => step.id === id) ?? { id });

const ROLES: Record<string, string> = { lead: "主程", reviewer: "复核员" };
export const roleName = (role: string): string => ROLES[role] ?? role;

/** `provider/model` 里的模型 */
export const runsOnLabel = (runsOn: string): string => modelLabel(runsOn.slice(runsOn.indexOf("/") + 1));

/** 步骤名下面那一行 */
export function whoDoes(step: Pick<WorkflowStepPlan, "kind" | "role" | "runsOn">): string {
  if (step.kind === "confirm") return "要你确认";
  return [roleName(step.role ?? ""), step.runsOn && runsOnLabel(step.runsOn)].filter(Boolean).join(" · ");
}

const reviews = (step: Pick<WorkflowStepPlan, "pass">) => step.pass?.includes("review") ?? false;

/** 怎样算过，一项一项写全；工具写全名 */
export const passNames = ({ pass = [] }: Pick<WorkflowStepPlan, "pass">): string =>
  pass.length === 0
    ? ""
    : `要过：${pass.map((check) => (check === "review" ? "复核没查出问题" : check)).join("、")}。`;

/** 还没跑时：做完要怎样才算过 */
export function passWords({ kind, pass = [] }: Pick<WorkflowStepPlan, "kind" | "pass">): string {
  if (kind === "confirm") return "停下来问你";
  const tools = pass.filter((check) => check !== "review").length;
  const checks = [pass.includes("review") && "复核没查出问题", tools > 0 && `过 ${tools} 项工具检查`];
  return pass.length === 0 ? "做完就往下走" : `要${checks.filter(Boolean).join("，")}`;
}

/** 还没填的地方在文件里是 `{{名字}}`：换成表单上写的那个叫法 */
export const withLabels = (text: string, inputs: WorkflowListed["inputs"]): string =>
  text.replace(/\{\{\s*([\w-]+)\s*\}\}/g, (all, name: string) => {
    const input = inputs.find((i) => i.name === name);
    return input ? `「${input.label ?? input.name}」` : all;
  });

/** 一步到哪了。`now` 不给就不写用了多久 */
export function stepSaid(step: WorkflowStepNow, now?: number): Said {
  switch (step.status) {
    case "waiting":
      if (step.cut) return { mark: "wait", text: "停了，接着跑时重做" };
      return { mark: "wait", text: step.runs > 0 ? "退回了，等着重做" : "还没到" };
    case "running": {
      const time = step.since !== undefined && now !== undefined ? spent(now - step.since) : undefined;
      const again = step.runs > 1;
      const doing = reviews(step) ? (again ? "复核中" : "正在复核") : again ? "进行中" : "正在做";
      // 说「次」不说「轮」：停下重做的也算一次，不占「最多几轮」
      return {
        mark: "progress",
        text: [again ? `第 ${step.runs} 次${doing}` : doing, time].filter(Boolean).join("，"),
      };
    }
    case "asking":
      return { mark: "ask", text: "等你决定" };
    case "done":
      if (step.kind === "confirm") return { mark: "done", text: "你同意了" };
      // 宿主记了「通过」才算通过；跑成了只是做完
      if (!step.passed) return { mark: "done", text: "已完成" };
      return { mark: "pass", text: reviews(step) ? "没查出问题" : "检查通过" };
    case "not_passed":
      return { mark: "fail", text: reviews(step) ? "查出了问题" : "没通过" };
    case "untaken":
      return { mark: "none", text: "做完了，没法核实" };
    case "failed":
      return { mark: "fail", text: "没做完" };
    case "outdated":
      return { mark: "none", text: "文件改了，要重新核对" };
    case "dropped":
      if (step.runs === 0) return { mark: "off", text: "没有做" };
      return { mark: "off", text: step.kind === "confirm" ? "没有决定" : "没做完" };
  }
}

/** 这一次跑到哪了，一句话 */
export function runSaid(run: WorkflowRunNow): Said {
  const names = (status: WorkflowStepNow["status"][]) =>
    run.steps
      .filter((step) => status.includes(step.status))
      .map((step) => `「${stepName(step)}」`)
      .join("");
  if (run.status === "completed") return { mark: "done", text: "跑完了" };
  if (run.status === "cancelled") return { mark: "off", text: "不跑了" };
  if (run.status === "running") {
    const doing = names(["running"]);
    return { mark: "progress", text: doing ? `正在做${doing}` : "正在跑" };
  }
  switch (run.paused?.reason) {
    case "confirm":
      return { mark: "ask", text: `${names(["asking"])}等你决定` };
    case "budget":
      return { mark: "none", text: "到上限了，停在这里" };
    case "failed":
      return { mark: "fail", text: `${names(["failed"])}没做完` };
    case "not_passed":
      return { mark: "fail", text: `${names(["not_passed"])}没通过` };
    case "host":
      return { mark: "none", text: "核对不了，停在这里" };
    case "person":
      return { mark: "off", text: "你停下了，可以接着跑" };
    default:
      return { mark: "off", text: "停在这里，可以接着跑" };
  }
}

/** 一次流程现在的样子。助手进程没了，还写着「正在做」的那几步其实也停了 */
export function shownRun({ run, cut }: { run: WorkflowRunNow; cut?: true | undefined }): Said & {
  steps: WorkflowStepNow[];
} {
  if (!cut) return { ...runSaid(run), steps: run.steps };
  const steps = run.steps.map((step) =>
    step.status === "running" ? { ...step, status: "waiting" as const, cut } : step,
  );
  return { mark: "off", text: "助手中途退出过，停在这里", steps };
}

/** 停在哪一步要人管：没做完的、没通过的、核对不了的 */
export const stuckSteps = (run: WorkflowRunNow): WorkflowStepNow[] =>
  run.steps.filter(({ status }) => ["failed", "not_passed", "untaken"].includes(status));

/** 请你决定的那一步；流程在跑时别的步骤还没停下，先不问 */
export const askingStep = (state: WorkflowsState | null): WorkflowStepNow | undefined =>
  state?.busy ? undefined : state?.run?.steps.find(({ status }) => status === "asking");

/** 用量按万写 */
export const inTenThousands = (tokens: number): string => String(Math.round(tokens / 1000) / 10);

export function usedWords({ spent: used, limits }: Pick<WorkflowRunNow, "spent" | "limits">): string[] {
  return [
    `请求 ${used.requests} / ${limits.steps}`,
    `用量 ${inTenThousands(used.tokens)} / ${inTenThousands(limits.tokens)} 万`,
    ...(limits.cost === undefined ? [] : [`费用 ${(used.cost ?? 0).toFixed(2)} / ${limits.cost} 美元`]),
  ];
}

export const problemWords = (
  { message, line, step }: WorkflowProblemView,
  steps: readonly Named[] = [],
): string =>
  [line !== undefined && `第 ${line} 行`, step && `「${nameIn(steps, step)}」`].filter(Boolean).join("") +
  (line === undefined && !step ? "" : "：") +
  message;

/** 列表里说明那一行：写错的说哪里错，能跑的说干什么用 */
export function listedSaid({ problems, description }: WorkflowListed): { broken: boolean; text: string } {
  const [wrong, ...more] = problems.filter((p) => p.blocking);
  if (!wrong) return { broken: false, text: description };
  const others = more.length > 0 ? `还有 ${more.length} 处。` : "";
  return { broken: true, text: `${problemWords(wrong)}${others}` };
}

/** 没过、不同意时退回到哪 */
export function redoWords(step: WorkflowStepPlan, steps: readonly Named[]): string | undefined {
  if (!step.redo) return undefined;
  const to = `「${nameIn(steps, step.redo.step)}」`;
  return step.kind === "confirm"
    ? `你可以退回给${to}，最多 ${step.redo.times} 次。`
    : `没过就退回给${to}，最多 ${step.redo.times} 轮。`;
}

/** 确认步骤还能不能退回；退满了就只剩同意和不跑了 */
export const canSendBack = (step: WorkflowStepNow, run: WorkflowRunNow): boolean =>
  step.redo !== undefined &&
  (run.rounds.find((r) => r.by === "person" && r.step === step.redo?.step)?.count ?? 0) < step.redo.times;
