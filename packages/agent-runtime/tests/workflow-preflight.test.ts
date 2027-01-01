// Before a workflow starts (#546): the three real ones pass against the tools we ship, and every way a run
// would fail later is said now, naming the step and what to change.
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import "../src/models/catalog.js";
import type { DiscoveredModel } from "../src/models/discovery.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, type RoutingConfig } from "../src/models/router.js";
import type { ToolSpec } from "../src/models/types.js";
import { AgentProfileRegistry } from "../src/profiles.js";
import { describeWorkflowProblem, parseWorkflow } from "../src/workflow/format.js";
import {
  type CheckWorkflowOptions,
  checkWorkflow,
  previewWorkflow,
  tokenPrice,
} from "../src/workflow/preflight.js";

/** The tools of the host and the plugins in this repository, named as the host names them. */
const SURFACE = new URL("../../../tool-surface/", import.meta.url);
const HOST_TOOLS: ToolSpec[] = readdirSync(SURFACE).flatMap((file) => {
  const { tools } = JSON.parse(readFileSync(new URL(file, SURFACE), "utf8")) as { tools: ToolSpec[] };
  const plugin = `nexteda_${file.replace(".json", "").replaceAll("-", "_")}__`;
  return tools.map((tool) => ({ ...tool, name: file === "host.json" ? tool.name : plugin + tool.name }));
});

const roles = mkdtempSync(path.join(os.tmpdir(), "nexteda-roles-"));
afterAll(() => rmSync(roles, { recursive: true, force: true }));
const ROLE_FILES: Record<string, string> = {
  // They look things up online and record evidence, which a read-only role can't: held to a few tools instead.
  "selection-checker": `readOnly: false
tools:
  - nexteda_eda_jlceda__jlceda_read_parts
  - nexteda_supply_jlcpcb__stock_check
  - nexteda_datasheet_extract__datasheet_check_selection
  - workspace_record_evidence`,
  "mfg-checker": `readOnly: false
tools:
  - nexteda_mfg_check__mfg_cross_check
  - nexteda_impedance_check__imp_check_board
  - workspace_record_evidence`,
  looker: "readOnly: true",
  drafter: "readOnly: false",
  narrow: "readOnly: false\ntools: [workspace_status]",
  banned: "readOnly: false\ndisallowedTools: [workspace_export_bundle]",
  typo: "model: 随便",
  broken: "readOnly: maybe",
};
for (const [name, settings] of Object.entries(ROLE_FILES)) {
  writeFileSync(path.join(roles, `${name}.md`), `---\ndescription: 试\n${settings}\n---\n做事。\n`);
}

const ENV = { ANTHROPIC_API_KEY: "k", OPENAI_API_KEY: "k", OPENROUTER_API_KEY: "k", DEEPSEEK_API_KEY: "" };
const ROUTING: RoutingConfig = {
  default: { provider: "anthropic", model: "claude-opus-5-6" },
  overrides: { reviewer: { provider: "openai", model: "gpt-6.3-astra" } },
};
interface With extends Partial<Omit<CheckWorkflowOptions, "inputs">> {
  routing?: RoutingConfig;
  inputs?: Record<string, string>;
}
function check(text: string, { routing = ROUTING, inputs, ...options }: With = {}) {
  const { workflow, problems, lines } = parseWorkflow(text);
  if (!workflow) throw new Error(problems.map((p) => describeWorkflowProblem(p)).join("\n"));
  const registry = new ProviderRegistry();
  const transport = { complete: () => Promise.reject(new Error("nothing is sent in a check")) };
  const checked = checkWorkflow(workflow, {
    profiles: AgentProfileRegistry.discover({ userDir: roles }),
    registry,
    router: new ModelRouter({ registry, transport, routing, env: ENV }),
    hostTools: HOST_TOOLS,
    lines,
    ...(inputs ? { inputs: new Map(Object.entries(inputs)) } : {}),
    ...options,
  });
  const say = (blocking: boolean) =>
    checked.problems.filter((p) => p.blocking === blocking).map((p) => describeWorkflowProblem(p));
  return { ...checked, stops: say(true), hints: say(false) };
}
const steps = (...rows: string[]) =>
  `name: 试\ndescription: 试\nsteps:\n${rows.map((r) => `  ${r}\n`).join("")}`;
const example = (name: string) =>
  readFileSync(new URL(`./fixtures/workflows/${name}.yaml`, import.meta.url), "utf8");
const EXPORT = "nexteda_eda_jlceda__jlceda_export_schematic";
const CHECK = "nexteda_mfg_check__mfg_cross_check";

describe("the three workflows of docs/编排流程.md", () => {
  it("can start with the tools in this repository", () => {
    for (const name of ["schematic-cross-review", "part-selection", "before-production"]) {
      const { stops, plan } = check(example(name));
      expect(stops, name).toEqual([]);
      expect(plan, name).toBeDefined();
    }
  });

  it("are planned with the inputs in place, and with the model each step runs on", () => {
    const { plan } = check(example("schematic-cross-review"), { inputs: { schematic: "b/电源.eprj3" } });
    expect(plan?.limits).toEqual({ steps: 80, tokens: 400_000 });
    const [prepare, first, second, signoff] = plan?.steps ?? [];
    expect(prepare?.step).toMatchObject({ do: expect.stringContaining("导出 b/电源.eprj3 最新网表") });
    expect(prepare?.runsOn).toMatchObject({ provider: "anthropic", model: "claude-opus-5-6" });
    expect(first?.runsOn).toMatchObject({ provider: "anthropic", model: "claude-sonnet-5-6" });
    expect(second?.runsOn).toMatchObject({ provider: "openai", model: "gpt-6.3-astra" });
    expect(second?.role).toMatchObject({ name: "reviewer", readOnly: true });
    expect(signoff).toEqual({ step: expect.objectContaining({ kind: "confirm" }) });
  });
});

it("can be read before anything is filled in: defaults in place, models named, wrong steps kept", () => {
  const { workflow } = parseWorkflow(`name: 试
description: 试
inputs:
  board: { label: 哪块板 }
  by: { default: openai/gpt-6.3-astra }
steps:
  draw: { role: nobody, do: "画 {{board}}" }
  look: { role: reviewer, model: "{{by}}", needs: draw, do: "看 {{board}}，用 {{by}}" }
`);
  if (!workflow) throw new Error("does not parse");
  const registry = new ProviderRegistry();
  const transport = { complete: () => Promise.reject(new Error("nothing is sent")) };
  const router = new ModelRouter({ registry, transport, routing: ROUTING, env: ENV });
  const profiles = AgentProfileRegistry.discover({ userDir: roles });
  const { steps, limits } = previewWorkflow(workflow, { profiles, router, registry });
  expect(limits).toEqual({ steps: 100, tokens: 500_000 });
  expect(steps).toMatchObject([
    { step: { id: "draw", do: "画 {{board}}" } },
    {
      // A reviewer's step has to pass its own review, also when the file leaves it out.
      step: { do: "看 {{board}}，用 openai/gpt-6.3-astra", pass: ["review"] },
      runsOn: { provider: "openai", model: "gpt-6.3-astra" },
    },
  ]);
  expect(steps[0]?.runsOn).toBeUndefined();
});

describe("what stops a workflow before it starts", () => {
  const cases: Record<string, [text: string, says: RegExp, options?: With]> = {
    没有的角色: [
      steps("a: { role: 审查员, do: x }"),
      /^第 4 行 步骤「a」：没有「审查员」这个角色。现在有 lead、reviewer、/,
    ],
    写坏的角色: [
      steps("a: { role: Broken, do: x }"),
      /^第 4 行 步骤「a」：角色「broken」现在用不了：readOnly 只能写 true 或 false.*broken\.md）$/,
    ],
    没有的厂商: [
      steps("a:", "  role: lead", "  do: x", "  model: antropic/claude-opus-5-6"),
      /^第 7 行 步骤「a」：model 里的「antropic」不是认识的厂商。现在能用的有 anthropic、openai、/,
    ],
    没有密钥: [
      steps("a:", "  role: lead", "  do: x", "  model: deepseek/deepseek-flash"),
      /^第 7 行 步骤「a」：「deepseek」还没有密钥。到设置里填上/,
    ],
    主程自己没有密钥: [
      steps("a: { role: lead, do: x }"),
      /^第 4 行 步骤「a」：「kimi」还没有密钥/,
      { routing: { default: { provider: "kimi", model: "kimi-k3" } } },
    ],
    模型写法不对: [
      steps("a: { role: lead, do: x, model: claude }"),
      /：model 写的是「claude」，读不懂。能写 inherit/,
    ],
    角色文件里的模型写法不对: [
      steps("a: { role: typo, do: x }"),
      /：角色「typo」的 model 写的是「随便」，读不懂/,
    ],
    思考档位写错: [
      steps("a: { role: lead, do: x, model: openai/gpt-6.3-astra#highest }"),
      /# 后面不是认识的思考档位/,
    ],
    输入给的模型没有密钥: [
      example("schematic-cross-review"),
      /^第 21 行 步骤「review_a」：「deepseek」还没有密钥/,
      { inputs: { reviewer_a: "deepseek/deepseek-flash" } },
    ],
    输入没填: [
      `${steps("a: { role: lead, do: '看 {{board}}' }")}inputs:\n  board: { label: 工程文件 }\n`,
      /^第 6 行：「工程文件」还没有填。填上才能开始。$/,
    ],
    输入只填了空格: [
      `${steps("a: { role: lead, do: '看 {{board}}' }")}inputs:\n  board: {}\n`,
      /「board」还没有填/,
      { inputs: { board: "  " } },
    ],
    填了没有的输入: [
      steps("a: { role: lead, do: x }"),
      /填了「borad」，但流程里没有这个输入/,
      { inputs: { borad: "x" } },
    ],
    退回没有判断: [
      steps("a: { role: lead, do: x }", "b: { role: lead, do: x, needs: a, redo: { step: a, times: 1 } }"),
      /^第 5 行 步骤「b」：写了 redo 就要写 pass/,
    ],
    不是复核角色: [
      steps("a: { role: mfg-checker, do: x, pass: review }"),
      /角色「mfg-checker」交不了复核结论。换成 reviewer/,
    ],
    工具写了短名: [
      steps("a: { role: mfg-checker, do: x, pass: mfg_cross_check }"),
      new RegExp(`pass 要写工具的全名。「mfg_cross_check」的全名是 ${CHECK}。`),
    ],
    没有的工具: [
      steps("a: { role: lead, do: x, pass: exec_project_command }"),
      /现在没有「exec_project_command」这个工具.*自己跑的命令不算检查/,
    ],
    只读角色用会改东西的工具: [
      steps(`a: { role: looker, do: x, pass: ${EXPORT} }`),
      /这一步永远过不了：角色「looker」是只读的，用不了会改东西的「.*export_schematic」/,
    ],
    只读角色用要联网的工具: [
      steps("a: { role: looker, do: x, pass: nexteda_supply_jlcpcb__stock_check }"),
      /这一步永远过不了：角色「looker」是只读的，用不了要联网或要你点同意的「.*stock_check」.*readOnly: false/,
    ],
    角色没列这个工具: [
      steps("a: { role: narrow, do: x, pass: workspace_export_bundle }"),
      /这一步永远过不了：角色「narrow」的文件里 tools 没有列/,
    ],
    角色禁了这个工具: [
      steps("a: { role: banned, do: x, pass: workspace_export_bundle }"),
      /这一步永远过不了：角色「banned」的文件用 disallowedTools 禁了/,
    ],
    项目没连上: [
      steps("a: { role: reviewer, do: x }", `b: { role: lead, do: x, pass: ${EXPORT} }`),
      /^第 3 行：项目没有连上，拿不到检查结果，现在不能开始/,
      { hostTools: undefined },
    ],
    把请求上限当成步数: [
      `${steps("a: { role: lead, do: x }", "b: { role: reviewer, do: x, needs: a }")}limits:\n  steps: 2\n`,
      /^第 7 行：limits 里的 steps 太小（现在是 2）.*不是步骤的个数.*至少要 3 次/,
    ],
    花费上限遇到没有价格的模型: [
      `${steps("a: { role: lead, do: x }", "b: { role: lead, do: x }")}limits: { cost: 2 }\n`,
      /^第 6 行：「anthropic\/claude-opus-5-6」没有价格，现在只有 OpenRouter 给.*用它的有 a、b/,
    ],
  };
  it.each(Object.entries(cases))("%s", (_name, [text, says, options]) => {
    const { stops, plan } = check(text, options);
    expect(stops).toEqual([expect.stringMatching(says)]);
    expect(plan).toBeUndefined();
  });

  it("is not a limit on requests that is just enough", () => {
    const text = steps("a: { role: lead, do: x }", "b: { role: reviewer, do: x, needs: a }");
    expect(check(`${text}limits: { steps: 3 }\n`).stops).toEqual([]);
  });

  it("is all said at once", () => {
    const { stops } = check(
      steps(
        "a: { role: 甲, do: x }",
        "b: { role: lead, do: x, model: x/y, pass: nothing }",
        "c: { role: typo, do: x, redo: { step: b, times: 1 }, needs: b }",
      ),
    );
    expect(stops.map((line) => /步骤「(.)」/.exec(line)?.[1])).toEqual(["a", "b", "b", "c", "c"]);
  });
});

describe("a thinking level", () => {
  const withLevel = (level: string) =>
    check(steps(`a: { role: lead, do: x, model: "openai/gpt-6.3-astra#${level}" }`));

  it("the model does not have is refused here, not after an hour of work", () => {
    const registry = new ProviderRegistry();
    registry.rememberListedEffort("openai", "gpt-6.3-astra", { levels: ["low", "high"], source: "listing" });
    const transport = { complete: () => Promise.reject(new Error("unused")) };
    const router = new ModelRouter({ registry, transport, routing: ROUTING, env: ENV });
    const text = steps('a: { role: lead, do: x, model: "openai/gpt-6.3-astra#max" }');
    expect(check(text, { registry, router }).stops).toEqual([
      expect.stringMatching(/「gpt-6.3-astra」没有 #max 这个思考档位，能写的有 low、high。/),
    ]);
  });

  it("it has is taken", () => {
    expect(withLevel("high")).toMatchObject({ stops: [], plan: { steps: [{ runsOn: { effort: "high" } }] } });
  });
});

describe("a limit in dollars", () => {
  const PRICES: Record<string, DiscoveredModel["pricing"]> = {
    "qwen/qwen4-max": { prompt: "0.0000012", completion: "0.000006" },
    "free/model:free": { prompt: "0", completion: "0" },
    "openrouter/auto": { prompt: "-1", completion: "-1" },
    "half/listed": { prompt: "0.000001" },
    "blank/price": { prompt: "", completion: "" },
  };
  const listing: CheckWorkflowOptions["listing"] = ({ provider, model }) =>
    provider === "openrouter" && PRICES[model] ? { id: model, pricing: PRICES[model] } : undefined;
  const run = (model: string, routing: Partial<RoutingConfig> = {}, role = "drafter") =>
    check(`${steps(`a: { role: ${role}, do: x, model: "${model}" }`)}limits: { cost: 2 }\n`, {
      listing,
      routing: { ...ROUTING, ...routing },
    }).stops;

  it("is taken when every model has a price, and free is a price", () => {
    expect(run("openrouter/qwen/qwen4-max")).toEqual([]);
    expect(run("openrouter/free/model:free")).toEqual([]);
  });

  it("is refused for a model without a fixed or known one", () => {
    for (const model of ["openrouter/auto", "half/listed", "blank/price", "not/listed"]) {
      expect(run(`openrouter/${model}`), model).toEqual([expect.stringMatching(/没有查到价格.*用它的有 a/)]);
    }
  });

  it("looks at the models a run goes to when one fails, all of them", () => {
    const fallbacks = [
      { provider: "openrouter", model: "qwen/qwen4-max" },
      { provider: "openrouter", model: "openrouter/auto" },
      { provider: "openai", model: "gpt-6-luna" },
    ];
    expect(run("openrouter/qwen/qwen4-max", { fallbacks: fallbacks.slice(0, 1) })).toEqual([]);
    const stops = run("openrouter/qwen/qwen4-max", { fallbacks });
    expect(stops.filter((s) => /「openrouter\/openrouter\/auto」.*备用模型/.test(s))).toHaveLength(1);
    expect(stops.filter((s) => /「openai\/gpt-6-luna」没有价格.*备用模型/.test(s))).toHaveLength(1);
  });

  it("looks at the model a long history goes to", () => {
    const routing = {
      default: { provider: "openrouter", model: "qwen/qwen4-max" },
      longContext: { provider: "openai", model: "gpt-6-luna" },
    };
    expect(run("inherit", routing, "lead")).toEqual([
      expect.stringMatching(/「openai\/gpt-6-luna」没有价格/),
    ]);
  });

  it("counts nothing as a price in dollars but what OpenRouter lists", () => {
    const pricing = { prompt: "1", completion: "1" };
    expect(tokenPrice({ provider: "orcarouter", model: "m" }, { id: "m", pricing })).toBeUndefined();
    expect(tokenPrice({ provider: "openrouter", model: "m" }, { id: "m", pricing })).toEqual({
      prompt: 1,
      completion: 1,
    });
  });
});

describe("what the person is told, and may start all the same", () => {
  it("two reviews side by side on one vendor's models", () => {
    const { hints, plan } = check(example("schematic-cross-review"), {
      inputs: { reviewer_b: "anthropic/claude-opus-5-6" },
    });
    expect(hints).toEqual([expect.stringMatching(/review_a、review_b 同时复核，用的却是同一家的模型/)]);
    expect(plan).toBeDefined();
  });

  it("a review by the vendor that did the work, unless another vendor reviews it too", () => {
    const alone = steps("a: { role: lead, do: x }", "b: { role: reviewer, do: x, needs: a, model: inherit }");
    const routing = { default: ROUTING.default };
    expect(check(alone, { routing }).hints).toEqual([
      expect.stringMatching(/复核（b）和前面干活的步骤用的是同一家的模型/),
    ]);
    expect(check(alone).hints).toEqual([]);
    // One of the two is Anthropic's, as is the lead.
    expect(check(example("schematic-cross-review")).hints).toEqual([]);
  });

  it("steps that both write and don't wait for each other", () => {
    const text = steps(
      "a: { role: lead, do: x }",
      "b: { role: drafter, do: x, needs: a }",
      "c: { role: drafter, do: x, needs: a }",
      "d: { role: looker, do: x, needs: a }",
    );
    expect(check(text).hints).toEqual([
      expect.stringMatching(/^第 3 行：b、c 都能改文件，不会同时跑，按写在文件里的先后一个一个来/),
    ]);
  });

  it("a model nobody has listed, which is often a slip", () => {
    const text = steps("a: { role: lead, do: x, model: anthropic/claude-opsu-5-6 }");
    const { hints, plan } = check(text);
    expect(hints).toEqual([expect.stringMatching(/没见过「anthropic\/claude-opsu-5-6」这个模型/)]);
    expect(plan).toBeDefined();
    // A gateway or a local server may carry any model.
    expect(check(steps("a: { role: lead, do: x, model: ollama/my-own }")).hints).toEqual([]);
  });
});
