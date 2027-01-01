import { expect, it } from "vitest";
import type { WorkflowRunNow, WorkflowStepNow, WorkflowsState } from "../../shared/workflows";
import {
  askingStep,
  canSendBack,
  listedSaid,
  passWords,
  problemWords,
  runSaid,
  stepSaid,
  usedWords,
  whoDoes,
  withLabels,
} from "./words";

const step = (over: Partial<WorkflowStepNow> = {}): WorkflowStepNow => ({
  id: "a",
  kind: "role",
  text: "做",
  needs: [],
  status: "waiting",
  runs: 0,
  requests: 0,
  tokens: 0,
  calls: [],
  ...over,
});
const run = (over: Partial<WorkflowRunNow> = {}): WorkflowRunNow => ({
  runId: "r",
  name: "复核",
  status: "running",
  limits: { steps: 80, tokens: 400_000 },
  spent: { requests: 23, tokens: 159_000 },
  rounds: [],
  steps: [step()],
  ...over,
});
const review = { pass: ["review"] };

it("「没查出问题」「检查通过」和实心的圆只给宿主记过的；跑成了只说做完", () => {
  expect(stepSaid(step({ status: "done", ...review, passed: true }))).toEqual({
    mark: "pass",
    text: "没查出问题",
  });
  expect(stepSaid(step({ status: "done", pass: ["x__drc"], passed: true })).text).toBe("检查通过");
  for (const unproven of [step({ status: "done", ...review }), step({ status: "done" })])
    expect(stepSaid(unproven)).toEqual({ mark: "done", text: "已完成" });
  expect(stepSaid(step({ status: "untaken", ...review })).mark).not.toBe("pass");
});

it("一步到哪了：第几次、做了多久、停了要重做、退回了等着、不跑了", () => {
  const since = 1_000_000;
  const going = step({ status: "running", since, runs: 2, ...review });
  expect(stepSaid(going, since + 130_000).text).toBe("第 2 次复核中，2 分 10 秒");
  expect(stepSaid(going).text).toBe("第 2 次复核中");
  expect(stepSaid(step({ cut: true })).text).toBe("停了，接着跑时重做");
  expect(stepSaid(step({ runs: 1 })).text).toBe("退回了，等着重做");
  expect(stepSaid(step()).text).toBe("还没到");
  const dropped = { status: "dropped" } as const;
  expect(stepSaid(step(dropped))).toEqual({ mark: "off", text: "没有做" });
  expect(stepSaid(step({ ...dropped, runs: 1 })).text).toBe("没做完");
  expect(stepSaid(step({ ...dropped, runs: 1, kind: "confirm" })).text).toBe("没有决定");
});

it("这一次到哪了：说步骤的名字，没有名字用编号", () => {
  const steps = [step({ label: "复核 A", status: "running" }), step({ id: "b", status: "running" })];
  expect(runSaid(run({ steps })).text).toBe("正在做「复核 A」「b」");
  const failed = run({
    status: "paused",
    paused: { reason: "failed", message: "" },
    steps: [step({ label: "导出", status: "failed" })],
  });
  expect(runSaid(failed)).toEqual({ mark: "fail", text: "「导出」没做完" });
  expect(runSaid(run({ status: "paused", paused: { reason: "person", message: "" } })).text).toContain(
    "接着跑",
  );
});

it("用量按万写；没有限费用就不写费用", () => {
  expect(usedWords(run())).toEqual(["请求 23 / 80", "用量 15.9 / 40 万"]);
  const priced = {
    limits: { steps: 1, tokens: 1e4, cost: 2 },
    spent: { requests: 0, tokens: 0, cost: 0.126 },
  };
  expect(usedWords(priced)).toContain("费用 0.13 / 2 美元");
});

it("谁来做：认得的角色说中文，模型写给人看的名字", () => {
  expect(whoDoes({ kind: "role", role: "reviewer", runsOn: "qwen/qwen4-max" })).toMatch(/^复核员 · .*Qwen/);
  expect(whoDoes({ kind: "role", role: "power-reviewer" })).toBe("power-reviewer");
  expect(passWords({ kind: "role", pass: ["review", "x__drc"] })).toBe("要复核没查出问题，过 1 项工具检查");
});

it("写错的流程：第几行、哪一步，用步骤的名字", () => {
  const wrong = { message: "不能退回到后面", line: 14, step: "a", blocking: true };
  expect(problemWords(wrong, [{ id: "a", label: "查库存" }])).toBe("第 14 行「查库存」：不能退回到后面");
  expect(problemWords({ message: "没有密钥", blocking: true })).toBe("没有密钥");
  const flow = { problems: [wrong, { ...wrong, line: 20 }], description: "选型" } as never;
  expect(listedSaid(flow)).toEqual({ broken: true, text: "第 14 行「a」：不能退回到后面还有 1 处。" });
});

it("还没填的地方写表单上的叫法，不露出花括号；认不出的原样留着", () => {
  const inputs = [
    { name: "board", label: "画哪块板", required: true },
    { name: "note", required: false },
  ];
  expect(withLabels("画 {{board}}，{{ note }}，{{别的}}", inputs)).toBe(
    "画 「画哪块板」，「note」，{{别的}}",
  );
});

it("流程还在跑时先不问；退满了就不能再退", () => {
  const asking = step({ id: "ok", kind: "confirm", status: "asking", redo: { step: "a", times: 2 } });
  const now = run({ steps: [step(), asking] });
  const state = { run: now } as WorkflowsState;
  expect(askingStep(state)).toBe(asking);
  expect(askingStep({ ...state, busy: true })).toBeUndefined();
  expect(askingStep(null)).toBeUndefined();
  // 检查没过退回的不算在你的次数里
  const rounds = (count: number): WorkflowRunNow["rounds"] => [
    { step: "a", by: "checks", count: 9 },
    { step: "a", by: "person", count },
  ];
  expect(canSendBack(asking, { ...now, rounds: rounds(1) })).toBe(true);
  expect(canSendBack(asking, { ...now, rounds: rounds(2) })).toBe(false);
});
