// 流程页背后的一头：列出流程，起、停、接着跑，把运行到哪了整理成界面用的样子。先后、关卡和预算都由
// agent-runtime 的 WorkflowRunner 定（docs/编排流程.md 第 3 节），这里不另外判断。
import {
  type FoundWorkflows,
  findWorkflows,
  type OpenedWorkflow,
  placeholders,
  previewWorkflow,
  WORKFLOW_DEFAULT_LIMITS,
  type WorkflowEvent,
  type WorkflowFile,
  type WorkflowPlan,
  type WorkflowProblem,
  WorkflowRunner,
  type WorkflowRunOptions,
  type WorkflowStep,
  workflowNamed,
} from "@nexteda/agent-runtime";
import type { Problem } from "../shared/problem";
import {
  dropped,
  type WorkflowAction,
  type WorkflowCall,
  type WorkflowListed,
  type WorkflowProblemView,
  type WorkflowRunNow,
  type WorkflowStepPlan,
  type WorkflowsState,
} from "../shared/workflows";

/** 一步里留多少次工具调用 */
const MAX_CALLS = 100;
/** 工具调用来得密，攒一下再发 */
const SHOW_EVERY_MS = 100;

export interface WorkflowsOptions {
  /** 没有打开项目就没有 `projectRoot`；用户数据目录找不到就没有 `userDataDir`。缺一个都跑不了 */
  run: Omit<WorkflowRunOptions, "projectRoot" | "userDataDir" | "onEvent"> &
    Partial<Pick<WorkflowRunOptions, "projectRoot" | "userDataDir">> &
    Required<Pick<WorkflowRunOptions, "listing">>;
  send(state: WorkflowsState): void;
  /** 助手正在做一轮：它也会改文件，不和流程同时跑 */
  chatting(): boolean;
  /** 流程停下时，开着的确认卡没人等了 */
  closeCards(reason: string): void;
  /** 换成用户能照着做的话；有 `target`（`provider/model`）的是请求这个模型时出的错 */
  explain(error: unknown, target?: string): Problem;
  /** 抹掉密钥：流程文件是原样列出来的，里面可能有人写了密钥 */
  redact(text: string): string;
}

export class Workflows {
  private state: WorkflowsState | undefined;
  private runner: WorkflowRunner | undefined;
  private changed: OpenedWorkflow["changed"];
  /** 从决定要跑到停下：这段时间助手不接新的一轮。开始前先核对，要等宿主回话 */
  private running: false | "checking" | "going" = false;
  /** 核对的时候用户就叫停了 */
  private called: "pause" | "cancel" | undefined;
  /** 最近一次要看的是哪一份 */
  private wanted: WorkflowAction | undefined;
  private readonly calls = new Map<string, (WorkflowCall & { id: string })[]>();
  private readonly since = new Map<string, number>();
  private later: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly options: WorkflowsOptions) {}

  /** 新接上的窗口补一份；没有打开过流程页就没有 */
  latest(): WorkflowsState | undefined {
    return this.state && this.view();
  }

  /** 为什么现在不能跟助手说话 */
  busy(): string | undefined {
    return this.running ? "流程正在跑。等它停下，或者先停一下，再说话。" : undefined;
  }

  async act(action: WorkflowAction): Promise<void> {
    this.state ??= { listed: [], skipped: [], projectOff: false, unfinished: [] };
    // 窗口回到前面就会重读一次：用户要看的那句还没看完，别跟着没了
    if (action.do !== "load") delete this.state.failed;
    try {
      const refused = await this.do(action);
      if (refused) this.state.failed = { text: refused };
    } catch (error) {
      this.state.failed = this.options.explain(error);
    }
    this.show();
  }

  /** 做一件事；做不了就说为什么 */
  private async do(action: WorkflowAction): Promise<string | undefined> {
    const { runner, wanted } = this;
    switch (action.do) {
      case "load":
        this.look();
        if (!wanted || !("id" in wanted) || !this.find(wanted.id)) return undefined;
        // 文件、角色、标价都可能变了：最近核对的那一份跟着重新核对，不然改好了也还说跑不了。取标价要等，清单先发
        this.show();
        return this.check(wanted);
      case "pause":
      case "cancel":
        // 还在核对，没有东西可停：记下来，核对完就不跑
        if (this.running === "checking") this.called = action.do;
        else runner?.[action.do]();
        // 流程停着的时候，开着的卡是助手的
        if (this.running) this.options.closeCards(`用户${action.do === "pause" ? "停下" : "终止"}了流程`);
        this.look();
        return undefined;
      case "check":
        return this.check(action);
      case "forget": {
        const { userDataDir } = this.options.run;
        if (runner?.state.runId === action.runId) runner.cancel();
        else if (userDataDir) WorkflowRunner.forget(userDataDir, action.runId);
        this.look();
        return undefined;
      }
    }
    if (this.running) return "流程正在跑，等它停下再说。";
    if (this.options.chatting()) return "助手正在做事。等它停下，再跑流程。";
    if (action.do === "start" || action.do === "resume") {
      const refused = await this.open(action);
      // 没开起来也重新列一遍：多半是文件刚变了，要看的是现在这一份
      this.look();
      return refused;
    }
    if (!runner) return "没有打开的流程。";
    const refused =
      action.do === "answer"
        ? runner.answer(action.step, action.asked, action.choice, action.note)
        : action.do === "retry"
          ? runner.retry(action.step)
          : action.do === "raise"
            ? runner.raiseLimits(action.limits)
            : undefined;
    if (!refused) void this.go(runner);
    return refused;
  }

  private look(): void {
    const { projectRoot, userDataDir } = this.options.run;
    const found = this.files();
    this.state = {
      ...this.state,
      listed: found.workflows.map((file) => this.listed(file)),
      skipped: found.skipped,
      projectOff: found.projectOff,
      unfinished:
        projectRoot && userDataDir
          ? WorkflowRunner.unfinished(userDataDir, projectRoot).map(({ runId, id, startedAt }) => ({
              runId,
              id,
              startedAt,
            }))
          : [],
    };
  }

  private async check(
    action: Extract<WorkflowAction, { do: "check" | "start" }>,
  ): Promise<string | undefined> {
    const file = this.find(action.id);
    if (!file) return GONE;
    this.wanted = action;
    const checked = await WorkflowRunner.check(file, filled(action.inputs), this.options.run);
    // 等的时候又要看别的了
    if (this.wanted === action) this.found(action.id, checked);
    return undefined;
  }

  private async open(
    action: Extract<WorkflowAction, { do: "start" | "resume" }>,
  ): Promise<string | undefined> {
    const { projectRoot, userDataDir } = this.options.run;
    if (!projectRoot) return "先打开一个项目，再跑流程。";
    if (!userDataDir) return "找不到存用户数据的文件夹，跑不了流程。";
    const file = action.do === "start" ? this.find(action.id) : undefined;
    if (action.do === "start" && !file) return GONE;
    this.wanted = action;
    this.running = "checking";
    this.called = undefined;
    this.show();
    try {
      const onEvent = (event: WorkflowEvent) => this.onEvent(event);
      const options = { ...this.options.run, projectRoot, userDataDir, onEvent };
      const opened =
        action.do === "resume"
          ? await WorkflowRunner.resume(action.runId, options, action.digest)
          : await WorkflowRunner.start(file as WorkflowFile, filled(action.inputs), options, action.digest);
      this.found(action.do === "start" ? action.id : action.runId, opened);
      if (!opened.runner) return undefined;
      const refused = action.do === "start" && action.limits && opened.runner.raiseLimits(action.limits);
      if (refused) {
        opened.runner.cancel();
        return refused;
      }
      this.runner = opened.runner;
      this.changed = opened.changed;
      this.calls.clear();
      this.since.clear();
    } finally {
      this.running = false;
    }
    if (action.do === "start") {
      if (this.called === "cancel") this.runner.cancel();
      if (!this.called) void this.go(this.runner);
    }
    return undefined;
  }

  /** 跑到做完、要问人或停下 */
  private async go(runner: WorkflowRunner): Promise<void> {
    this.running = "going";
    try {
      await runner.run();
    } catch (error) {
      if (this.state) this.state.failed = this.options.explain(error);
    } finally {
      this.running = false;
      this.options.closeCards("流程停下了");
      this.look();
      this.show();
    }
  }

  private onEvent(event: WorkflowEvent): void {
    if (event.kind === "step_started") {
      this.calls.delete(event.step);
      this.since.set(event.step, Date.parse(event.ts));
    }
    if (event.kind !== "agent") {
      this.show();
      return;
    }
    const { step, event: did } = event;
    const calls = this.calls.get(step) ?? [];
    this.calls.set(step, calls);
    if (did.type === "tool_called") {
      const { callId: id, name, title } = did;
      calls.push({ id, name, ...(title ? { title } : {}), state: "running" });
      if (calls.length > MAX_CALLS) calls.shift();
    } else if (did.type === "tool_blocked" || did.type === "tool_ended") {
      const call = calls.find(({ id }) => id === did.callId);
      if (!call) return;
      // 拦下的也会有一条结束
      if (did.type === "tool_blocked") call.state = "blocked";
      else if (call.state === "running") call.state = did.isError ? "error" : "done";
    } else return;
    this.later ??= setTimeout(() => this.show(), SHOW_EVERY_MS);
  }

  private show(): void {
    clearTimeout(this.later);
    this.later = undefined;
    if (this.state) this.options.send(this.view());
  }

  private view(): WorkflowsState {
    const { runner, state, changed } = this;
    const run = runner && { run: { ...this.now(runner), ...(changed ? { changed } : {}) } };
    // 一段一段字地抹：整个文本一起抹，带引号的密钥认不出来，数字里碰巧有一样的还会把格式弄坏
    const busy = this.running && { busy: true };
    return JSON.parse(JSON.stringify({ ...state, ...run, ...busy }), (_, part) =>
      typeof part === "string" ? this.options.redact(part) : part,
    );
  }

  private now({ name, plan, state }: WorkflowRunner): WorkflowRunNow {
    const { runId, status, paused, limits, spent, rounds } = state;
    const now: WorkflowRunNow = {
      runId,
      name,
      status,
      ...(paused ? { paused } : {}),
      limits,
      spent: {
        requests: spent.requests,
        tokens: spent.usage.inputTokens + spent.usage.outputTokens,
        ...(limits.cost === undefined ? {} : { cost: spent.cost }),
      },
      rounds: (["checks", "person"] as const).flatMap((by) =>
        [...rounds[by]].map(([step, count]) => ({ step, by, count })),
      ),
      steps: this.planned(plan).map((step) => {
        const at = state.steps.get(step.id);
        const { status = "waiting", runs = 0, error, excerpt, feedback, told = feedback, result } = at ?? {};
        const interrupted = at?.interrupted;
        // 出错时记下的是对方的原话；别的原因本来就是写给人看的
        const { text: why, detail } = error
          ? this.options.explain(Object.assign(new Error(at?.why), error), step.runsOn)
          : { text: status === "not_passed" ? (excerpt ?? at?.why) : at?.why };
        const since = status === "running" ? this.since.get(step.id) : undefined;
        const checks = result?.checks ?? [];
        return {
          ...step,
          status,
          runs,
          ...(since ? { since } : {}),
          ...(status === "waiting" && interrupted ? { cut: true as const } : {}),
          ...(why ? { why } : {}),
          ...(detail ? { detail } : {}),
          ...(told ? { feedback: told } : {}),
          // 要确认的一步，结果是写给下一步的模型看的
          ...(result && step.kind === "role"
            ? {
                result: {
                  text: excerpt ?? result.text,
                  links: result.links.map(({ uri, mimeType }) => ({
                    uri,
                    ...(mimeType ? { mimeType } : {}),
                  })),
                },
              }
            : {}),
          // 没有证据编号的那种只是跑成了
          ...(status === "done" && checks.length > 0 && checks.every((c) => c.evidence)
            ? { passed: true as const }
            : {}),
          ...(state.spentBy.get(step.id) ?? { requests: 0, tokens: 0 }),
          calls: (this.calls.get(step.id) ?? []).map(({ id: _, ...call }) => call),
        };
      }),
    };
    return status === "cancelled" ? dropped(now) : now;
  }

  /** 每次都重新读文件：列出来以后可能又改过 */
  private find(id: string): WorkflowFile | undefined {
    return workflowNamed(this.files(), id);
  }

  private files(): FoundWorkflows {
    const { projectRoot, userDataDir, policy } = this.options.run;
    return findWorkflows({
      ...(userDataDir ? { userDataDir } : {}),
      ...(projectRoot ? { project: { root: projectRoot, trusted: !policy.isUntrustedReadonly() } } : {}),
    });
  }

  private found(
    of: string,
    {
      problems,
      plan,
      approval,
    }: Pick<OpenedWorkflow, "approval"> & {
      problems: WorkflowProblem[];
      plan?: WorkflowPlan;
    },
  ): void {
    const shown = approval?.plan ?? plan;
    if (!this.state) return;
    this.state.checked = {
      of,
      problems: problems.map(problem),
      ...(shown ? { steps: this.planned(shown), limits: shown.limits } : {}),
      ...(approval ? { approval: approval.digest } : {}),
    };
  }

  private listed(file: WorkflowFile): WorkflowListed {
    const { id, source, workflow, problems } = file;
    const { projectRoot, userDataDir, profiles } = this.options.run;
    const approval =
      projectRoot && userDataDir
        ? WorkflowRunner.unapproved(file, { projectRoot, userDataDir, profiles })
        : undefined;
    const models = (workflow?.steps ?? []).flatMap((step) =>
      step.kind === "role" ? placeholders(step.model ?? "") : [],
    );
    const plan = workflow && previewWorkflow(workflow, this.options.run);
    return {
      id,
      source,
      file: file.file,
      name: workflow?.name ?? id,
      description: workflow?.description ?? "",
      inputs: (workflow?.inputs ?? []).map(({ required, ...input }) => ({
        ...input,
        required: required ?? input.default === undefined,
        ...(models.includes(input.name) ? { model: true as const } : {}),
      })),
      limits: plan?.limits ?? WORKFLOW_DEFAULT_LIMITS,
      steps: plan ? this.planned(plan) : [],
      problems: problems.map(problem),
      ...(approval ? { approval } : {}),
    };
  }

  private planned({ steps }: WorkflowPlan): WorkflowStepPlan[] {
    return steps.map(({ step, runsOn }) => ({
      ...this.stepPlan(step),
      ...(runsOn ? { runsOn: `${runsOn.provider}/${runsOn.model}` } : {}),
    }));
  }

  private stepPlan(step: WorkflowStep): WorkflowStepPlan {
    const { id, label, kind, needs, redo } = step;
    const base = { id, ...(label ? { label } : {}), kind, needs, ...(redo ? { redo } : {}) };
    if (step.kind === "confirm") return { ...base, text: step.confirm };
    const role = this.options.run.profiles.get(step.role);
    return {
      ...base,
      text: step.do,
      role: step.role,
      ...(step.pass ? { pass: step.pass } : {}),
      ...(role ? { mayWrite: !role.readOnly } : {}),
    };
  }
}

const GONE = "没有这个流程了：文件被删掉或改了名。";

const filled = (inputs: Record<string, string>) => new Map(Object.entries(inputs));

const problem = ({ message, line, step, blocking }: WorkflowProblem): WorkflowProblemView => ({
  message,
  ...(line === undefined ? {} : { line }),
  ...(step === undefined ? {} : { step }),
  blocking,
});
