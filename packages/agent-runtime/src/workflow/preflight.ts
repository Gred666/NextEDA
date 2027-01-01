/**
 * What has to hold before a workflow starts (#546): every role, model, tool and price it needs is there. A
 * run costs money and hours, so what can be known beforehand is said beforehand, all of it at once.
 */
import type { DiscoveredModel } from "../models/discovery.js";
import { effortSupport, resolveEffort, UnsupportedEffortError } from "../models/effort.js";
import { isUnknownEndpoint, type ProviderRegistry } from "../models/registry.js";
import { type ModelRouter, parseModelSpec, type RouteTarget } from "../models/router.js";
import type { ToolSpec } from "../models/types.js";
import { vendorFamily } from "../models/vendors.js";
import { oneLine } from "../pack-catalog.js";
import { PolicyEngine } from "../policy.js";
import type { AgentProfile, AgentProfileRegistry } from "../profiles.js";
import { nameKey } from "./discover.js";
import {
  fillInputs,
  listed,
  placeholders,
  REVIEW_CHECK,
  stepsBefore,
  WORKFLOW_DEFAULT_LIMITS,
  type Workflow,
  type WorkflowLimits,
  type WorkflowProblem,
  type WorkflowRoleStep,
  type WorkflowStep,
} from "./format.js";

/** The one provider whose listing states prices, in US dollars per token. */
const PRICED_PROVIDER = "openrouter";

export interface CheckWorkflowOptions {
  profiles: AgentProfileRegistry;
  router: ModelRouter;
  registry: ProviderRegistry;
  /**
   * Every tool the host offers (`HostMcpGateway.listTools()`), whether its plugin runs yet or not; not only
   * those shown to a model at the moment. Absent when no host is connected.
   */
  hostTools?: readonly ToolSpec[];
  /** What the person filled in, by the input's name. */
  inputs?: ReadonlyMap<string, string>;
  /** `ParsedWorkflow.lines`, so that a problem can say its line. */
  lines?: ReadonlyMap<string, number>;
  /** What the provider's listing says about a model; prices come from here. */
  listing?: (target: RouteTarget) => DiscoveredModel | undefined;
}

/** A step as it will run. */
export interface PlannedStep {
  /** With the inputs filled in, and `pass` as it applies when the file leaves it out. */
  step: WorkflowStep;
  role?: AgentProfile;
  runsOn?: RouteTarget;
}

export interface WorkflowPlan {
  limits: Required<Omit<WorkflowLimits, "cost">> & Pick<WorkflowLimits, "cost">;
  steps: PlannedStep[];
}

export interface CheckedWorkflow {
  problems: WorkflowProblem[];
  /** Absent when a problem is blocking. */
  plan?: WorkflowPlan;
}

/** US dollars per token, or undefined when nobody states them: then a limit in dollars can't be kept. */
export function tokenPrice(
  target: RouteTarget,
  listedModel: DiscoveredModel | undefined,
): { prompt: number; completion: number } | undefined {
  if (target.provider !== PRICED_PROVIDER) return undefined;
  const { prompt = "", completion = "" } = listedModel?.pricing ?? {};
  // A model picker such as `openrouter/auto` says -1: the price is that of whatever it picks.
  const stated = [prompt, completion].every((price) => /^\d+(\.\d+)?(e-?\d+)?$/i.test(price));
  return stated ? { prompt: Number(prompt), completion: Number(completion) } : undefined;
}

export function checkWorkflow(workflow: Workflow, options: CheckWorkflowOptions): CheckedWorkflow {
  const check = new Preflight(workflow, options);
  const plan = check.run();
  const problems = check.problems.sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
  return { problems, ...(problems.some((p) => p.blocking) ? {} : { plan }) };
}

/**
 * Each step as it would run with nothing filled in yet, whatever is wrong with it: what a person reads before
 * they agree to it. An input without a default keeps its `{{name}}`.
 */
export function previewWorkflow(
  workflow: Workflow,
  { profiles, router, registry }: Pick<CheckWorkflowOptions, "profiles" | "router" | "registry">,
): WorkflowPlan {
  return new Preflight(workflow, { profiles, router, registry }).run();
}

class Preflight {
  readonly problems: WorkflowProblem[] = [];
  private readonly readOnlyPolicy = new PolicyEngine({ untrustedReadonlyMode: true });

  constructor(
    private readonly workflow: Workflow,
    private readonly options: CheckWorkflowOptions,
  ) {}

  run(): WorkflowPlan {
    const values = this.values();
    const steps = this.workflow.steps.map((step): PlannedStep => {
      if (step.kind === "confirm") return { step: { ...step, confirm: fillInputs(step.confirm, values) } };
      return this.roleStep({
        ...step,
        do: fillInputs(step.do, values),
        ...(step.model === undefined ? {} : { model: fillInputs(step.model, values).trim() }),
      });
    });
    if (!this.options.hostTools && steps.some(({ step }) => step.kind === "role" && step.pass)) {
      this.say(undefined, "steps", "项目没有连上，拿不到检查结果，现在不能开始。重新打开项目再试。");
    }
    const limits = { ...WORKFLOW_DEFAULT_LIMITS, ...this.workflow.limits };
    this.checkRequests(steps, limits.steps);
    if (limits.cost !== undefined) this.checkPrices(steps);
    this.checkSideBySide(steps);
    return { limits, steps };
  }

  /** `at`: the setting it is about, under the step when there is one. */
  private say(step: string | undefined, at: string, message: string, blocking = true): void {
    const { lines } = this.options;
    const line = step === undefined ? lines?.get(at) : lines?.get(`steps.${step}.${at}`);
    const near = line ?? (step === undefined ? undefined : lines?.get(`steps.${step}`));
    this.problems.push({
      ...(near === undefined ? {} : { line: near }),
      ...(step === undefined ? {} : { step }),
      message,
      blocking,
    });
  }

  private values(): Map<string, string> {
    const given = this.options.inputs ?? new Map<string, string>();
    const { inputs } = this.workflow;
    for (const name of given.keys()) {
      if (inputs.some((i) => i.name === name)) continue;
      this.say(
        undefined,
        "inputs",
        `填了「${oneLine(name, 64)}」，但流程里没有这个输入。流程可能刚改过，重新打开再填。`,
      );
    }
    const values = new Map<string, string>();
    for (const { name, label = name, default: fallback, required = fallback === undefined } of inputs) {
      const value = given.get(name)?.trim() || fallback;
      if (value !== undefined || !required) values.set(name, value ?? "");
      else this.say(undefined, `inputs.${name}`, `「${label}」还没有填。填上才能开始。`);
    }
    return values;
  }

  private roleStep(step: WorkflowRoleStep): PlannedStep {
    const role = this.options.profiles.get(step.role);
    if (!role) {
      this.say(step.id, "role", this.whyNoRole(step.role));
      return { step };
    }
    const pass = step.pass ?? (role.review ? [REVIEW_CHECK] : undefined);
    if (step.redo && !pass) {
      this.say(
        step.id,
        "redo",
        "写了 redo 就要写 pass，不然没法判断什么时候算没通过。看复核结论写 pass: review，看工具结果写工具的全名。",
      );
    }
    for (const check of pass ?? []) {
      const problem = check === REVIEW_CHECK ? whyNoReview(role) : this.whyNoTool(check, role);
      if (problem) this.say(step.id, "pass", problem);
    }
    const runsOn = this.runsOn(step, role);
    return { step: { ...step, ...(pass ? { pass } : {}) }, role, ...(runsOn ? { runsOn } : {}) };
  }

  private whyNoRole(name: string): string {
    const { profiles } = this.options;
    const problem = profiles.problems().find((p) => !p.loaded && nameKey(p.name) === nameKey(name));
    if (problem) return `角色「${problem.name}」现在用不了：${problem.message}（${problem.file}）`;
    return `没有「${oneLine(name, 64)}」这个角色。现在有 ${listed(profiles.list().map((p) => p.name))}。`;
  }

  /** Why this check could never hold in a step of this role. */
  private whyNoTool(name: string, role: AgentProfile): string | undefined {
    const { hostTools } = this.options;
    if (!hostTools) return undefined;
    const tool = hostTools.find((t) => t.name === name);
    if (!tool) {
      const full = hostTools.filter((t) => t.name.endsWith(`__${name}`)).map((t) => t.name);
      return full.length > 0
        ? `pass 要写工具的全名。「${name}」的全名是 ${listed(full)}。`
        : `现在没有「${name}」这个工具。名字写错了，或者带它的插件还没装、没授权。pass 只能写 review，或者项目和插件的工具；自己跑的命令不算检查。`;
    }
    const cant = `这一步永远过不了：角色「${role.name}」`;
    if (role.tools?.length && !role.tools.includes(name)) {
      return `${cant}的文件里 tools 没有列「${name}」。在角色文件里加上，或者换个角色。`;
    }
    if (role.disallowedTools?.includes(name)) {
      return `${cant}的文件用 disallowedTools 禁了「${name}」。在角色文件里去掉，或者换个角色。`;
    }
    // A read-only role is not offered tools that need the person's consent either (`runSubAgent`).
    const { allowed, requiresApproval } = this.readOnlyPolicy.evaluateToolCall(name, tool.annotations);
    if (!role.readOnly || allowed) return undefined;
    const why = requiresApproval ? "用不了要联网或要你点同意的" : "用不了会改东西的";
    return `${cant}是只读的，${why}「${name}」。换一个 readOnly: false 的角色，用 tools 只列它要用的工具。`;
  }

  /** The model a step runs on. One that can't be used is never swapped for another: people pick a second vendor on purpose. */
  private runsOn(step: WorkflowRoleStep, role: AgentProfile): RouteTarget | undefined {
    const { registry, router } = this.options;
    const spec = step.model ?? role.model;
    // An input that is not filled in was said already.
    if (placeholders(spec).length > 0) return undefined;
    const whose = step.model === undefined ? `角色「${role.name}」的 model` : "model";
    const at = step.model === undefined ? "role" : "model";
    const fail = (message: string): undefined => {
      this.say(step.id, at, message);
      return undefined;
    };
    const named = spec !== "inherit" && spec !== "reviewer";
    const parsed = named && !/\s/.test(spec) ? parseModelSpec(spec) : null;
    if (named && !parsed) {
      return fail(
        `${whose} ${spec ? `写的是「${oneLine(spec, 64)}」，读不懂` : "是空的"}。能写 inherit（和主程一样）、reviewer（设置里的复核模型），或者「厂商/模型名」，例如 deepseek/deepseek-flash。`,
      );
    }
    if (parsed?.model.includes("#")) {
      return fail(`${whose} 写的是「${spec}」，# 后面不是认识的思考档位。去掉 # 和后面的字就用默认档位。`);
    }
    const target = router.resolveRoleTarget(role.name, 0, spec);
    const { provider, model, effort } = target;
    const preset = registry.get(provider);
    if (!preset) {
      const ready = registry.list().filter((p) => router.canReach(p.id));
      return fail(
        `${whose} 里的「${provider}」不是认识的厂商。${ready.length > 0 ? `现在能用的有 ${listed(ready.map((p) => p.id))}。` : ""}`,
      );
    }
    if (!router.canReach(provider)) {
      return fail(`「${provider}」还没有密钥。到设置里填上，或者把这一步的 model 换成已经配好的。`);
    }
    try {
      const listedEffort = registry.listedEffort(provider, model);
      const support = effortSupport(provider, model, preset.wireApi, preset.compat, listedEffort);
      resolveEffort(support, effort, target);
    } catch (error) {
      if (!(error instanceof UnsupportedEffortError)) throw error;
      return fail(`「${model}」没有 #${effort} 这个思考档位，能写的有 ${error.levels.join("、")}。`);
    }
    if (named && !isUnknownEndpoint(preset) && registry.knownWindow(provider, model) === undefined) {
      this.say(
        step.id,
        at,
        `没见过「${provider}/${model}」这个模型。刚出的型号可以不管；写错了的话，到这一步会失败。`,
        false,
      );
    }
    return target;
  }

  /** `limits.steps` is easily taken for the number of steps, and then stops the run in the first of them. */
  private checkRequests(steps: PlannedStep[], limit: number): void {
    const least = steps
      .filter(({ step }) => step.kind === "role")
      // One request that calls the tool, one that reads its result.
      .reduce((sum, { step }) => sum + (step.kind === "role" && step.pass ? 2 : 1), 0);
    if (limit >= least) return;
    const now = this.workflow.limits.steps === undefined ? `没有写时是 ${limit}` : `现在是 ${limit}`;
    this.say(
      undefined,
      this.workflow.limits.steps === undefined ? "steps" : "limits.steps",
      `limits 里的 steps 太小（${now}）：它是整个流程一共能向模型发几次请求，不是步骤的个数。这个流程一次都不退回也至少要 ${least} 次，通常要多得多。`,
    );
  }

  /** Models that may answer without a stated price, and the steps that use them. */
  private checkPrices(steps: PlannedStep[]): void {
    const { router, listing } = this.options;
    const unpriced = new Map<string, { target: RouteTarget; steps: string[] }>();
    const look = (target: RouteTarget, step?: string) => {
      if (tokenPrice(target, listing?.(target))) return;
      const key = `${target.provider}/${target.model}`;
      const entry = unpriced.get(key) ?? { target, steps: [] };
      if (step !== undefined && !entry.steps.includes(step)) entry.steps.push(step);
      unpriced.set(key, entry);
    };
    for (const { step, role, runsOn } of steps) {
      if (!runsOn || !role || step.kind !== "role") continue;
      look(runsOn, step.id);
      // A long history may go to another model.
      look(router.resolveRoleTarget(role.name, Number.MAX_SAFE_INTEGER, step.model ?? role.model), step.id);
    }
    // The router names one fallback of a provider; all of them are among the models it may send to.
    for (const target of router.availableTargets()) {
      if (router.resolveFallbackModel(target.provider) !== undefined) look(target);
    }
    for (const [name, { target, steps: users }] of unpriced) {
      const who = users.length > 0 ? `用它的有 ${listed(users)}` : "它是出错时换过去的备用模型";
      const why =
        target.provider === PRICED_PROVIDER
          ? "没有查到价格：它没有固定价格，模型名写错了，或者还没有拿到价格表"
          : `没有价格，现在只有 OpenRouter 给`;
      this.say(
        undefined,
        "limits.cost",
        `「${name}」${why}，花了多少算不出来，cost 管不住它（${who}）。去掉 cost，用 steps 和 tokens 限量；或者换成 OpenRouter 上有价格的模型。`,
      );
    }
  }

  /** What the person may not expect of steps that don't wait for each other. */
  private checkSideBySide(steps: PlannedStep[]): void {
    const before = new Map(steps.map(({ step }) => [step.id, stepsBefore(this.workflow.steps, step.id)]));
    const waits = (a: PlannedStep, b: PlannedStep) => before.get(a.step.id)?.has(b.step.id) ?? false;
    const beside = (a: PlannedStep, b: PlannedStep) => a !== b && !waits(a, b) && !waits(b, a);
    const names = (some: PlannedStep[]) => listed(some.map(({ step }) => step.id));

    const writers = steps.filter(({ role }) => role && !role.readOnly);
    const inTurn = writers.filter((a) => writers.some((b) => beside(a, b)));
    if (inTurn.length > 0) {
      this.say(
        undefined,
        "steps",
        `${names(inTurn)} 都能改文件，不会同时跑，按写在文件里的先后一个一个来。`,
        false,
      );
    }
    const reviews = steps.filter(({ step }) => step.kind === "role" && step.pass?.includes(REVIEW_CHECK));
    const alike = reviews.filter((a) => reviews.some((b) => beside(a, b) && sameVendor(a, b)));
    if (alike.length > 0) {
      this.say(
        undefined,
        "steps",
        `${names(alike)} 同时复核，用的却是同一家的模型，容易看漏同样的问题。给其中一步的 model 换一家。`,
        false,
      );
    }
    const own = reviews.filter((r) => writers.some((w) => waits(r, w) && sameVendor(r, w)));
    if (own.length > 0 && own.length === reviews.length && alike.length === 0) {
      this.say(
        undefined,
        "steps",
        `复核（${names(own)}）和前面干活的步骤用的是同一家的模型，容易看漏同样的问题。给复核的 model 换一家。`,
        false,
      );
    }
  }
}

function whyNoReview(role: AgentProfile): string | undefined {
  return role.review
    ? undefined
    : `pass 写了 review，但角色「${role.name}」交不了复核结论。换成 reviewer，或者在角色文件里写 review: true（只读角色才行）。`;
}

function sameVendor(a: PlannedStep, b: PlannedStep): boolean {
  if (!a.runsOn || !b.runsOn) return false;
  const [x, y] = [a.runsOn, b.runsOn].map(({ provider, model }) => vendorFamily(provider, model));
  if (x !== undefined && y !== undefined) return x === y;
  return a.runsOn.provider === b.runsOn.provider && a.runsOn.model === b.runsOn.model;
}
