// @vitest-environment jsdom
import { act, createElement, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { WorkflowListed, WorkflowRunNow, WorkflowStepNow, WorkflowsState } from "../../shared/workflows";
import { FlowAsk } from "./FlowAsk";
import { Flows, type ShownRun } from "./Flows";
import { FlowTrail } from "./FlowTrail";
import { useFlowFocus } from "./focus";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const step = (id: string, over: Partial<WorkflowStepNow> = {}): WorkflowStepNow => ({
  id,
  kind: "role",
  role: "lead",
  text: `做 ${id}`,
  needs: [],
  status: "waiting",
  runs: 0,
  requests: 0,
  tokens: 0,
  calls: [],
  ...over,
});
const limits = { steps: 80, tokens: 400_000 };
const flow = (id: string, over: Partial<WorkflowListed> = {}): WorkflowListed => ({
  id,
  source: "user",
  file: `D:\\x\\${id}.yaml`,
  name: `流程 ${id}`,
  description: `说明 ${id}`,
  inputs: [],
  limits,
  steps: [{ id: "a", kind: "role", role: "lead", text: "画", needs: [] }],
  problems: [],
  ...over,
});
const run = (over: Partial<WorkflowRunNow> = {}): WorkflowRunNow => ({
  runId: "r1",
  name: "复核",
  status: "running",
  limits,
  spent: { requests: 3, tokens: 20_000 },
  rounds: [],
  steps: [step("a", { status: "running", runs: 1 }), step("b", { needs: ["a"] })],
  ...over,
});
const stopped = (
  reason: NonNullable<WorkflowRunNow["paused"]>["reason"],
  over: Partial<WorkflowRunNow> = {},
) => run({ status: "paused", paused: { reason, message: `因为 ${reason}` }, ...over });
const state = (over: Partial<WorkflowsState> = {}): WorkflowsState => ({
  listed: [],
  skipped: [],
  projectOff: false,
  unfinished: [],
  ...over,
});

const did = vi.fn();
let host: HTMLElement;
let root: ReturnType<typeof createRoot>;
const render = (node: ReactNode) => act(() => root.render(node));
/** 和主窗口一样：见过的都留在对话里 */
const show = (now: WorkflowsState | null, past: ShownRun[] = [], offline = false) => {
  const runs = [...past, ...(now?.run ? [{ run: now.run }] : [])];
  render(
    createElement(Flows, {
      state: now,
      runs: new Map(runs.map((r) => [r.run.runId, r])),
      models: null,
      offline,
      act: did,
    }),
  );
};
const button = (label: string) =>
  [...host.querySelectorAll<HTMLButtonElement>("button")].find(
    (b) => b.textContent === label || b.getAttribute("aria-label") === label,
  );
const press = (label: string) => act(() => button(label)?.click());
const labels = () =>
  [...host.querySelectorAll("button")].map((b) => b.getAttribute("aria-label") ?? b.textContent);
const fill = (field: Element | null, text: string) =>
  act(() => {
    const kind = field instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement;
    Object.getOwnPropertyDescriptor(kind.prototype, "value")?.set?.call(field, text);
    field?.dispatchEvent(new Event("input", { bubbles: true }));
  });

beforeAll(() => {
  // jsdom 没有实现模态对话框
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
});
beforeEach(() => {
  did.mockClear();
  useFlowFocus.getState().forget();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  document.body.textContent = "";
});

describe("列表", () => {
  it("写错的说第几行、不能直接跑；没看过的先看看；读不了的文件、没信任的项目都说", () => {
    show(
      state({
        listed: [
          flow("好的"),
          flow("带来的", { source: "project", approval: "d" }),
          flow("写错的", { problems: [{ message: "不能退回到后面", line: 14, blocking: true }] }),
        ],
        skipped: [{ file: "D:\\x\\大.yaml", message: "文件太大" }],
        projectOff: true,
      }),
    );
    expect(labels()).toEqual(["先看看「流程 带来的」", "跑「流程 好的」", "先看看「流程 写错的」"]);
    const text = host.textContent ?? "";
    expect(text).toContain("第 14 行：不能退回到后面");
    expect(text).not.toContain("说明 写错的");
    expect(text).toContain("跟着项目来的，你还没看过");
    expect(text).toContain("大.yaml文件太大");
    expect(text).toContain("项目还没有信任");
  });

  it("一个流程都没有：写清文件放哪里；助手没在运行时不说「正在读」", () => {
    show(state());
    expect(host.textContent).toContain(".nexteda/workflows/");
    show(null);
    expect(host.textContent).toContain("正在读流程");
    show(null, [], true);
    expect(host.textContent).toContain("助手没在运行");
  });

  it("没跑完的：接着看就去打开；不要了先问一次", () => {
    const unfinished = [{ runId: "r0", id: "好的", startedAt: new Date().toISOString() }];
    show(state({ listed: [flow("好的")], unfinished }));
    press("不要了");
    expect(did).not.toHaveBeenCalled();
    press("先留着");
    press("不要了");
    press("不跑了");
    expect(did.mock.calls).toEqual([[{ do: "forget", runId: "r0" }]]);
    press("接着看");
    expect(did).toHaveBeenLastCalledWith({ do: "resume", runId: "r0" });
    expect(host.textContent).toContain("正在打开");
  });

  it("这一次停着：最上面一条去看看，没跑完的里不再列一遍", () => {
    const unfinished = [{ runId: "r1", id: "好的", startedAt: new Date().toISOString() }];
    show(state({ run: stopped("confirm"), unfinished }));
    expect(labels()).toEqual(["去看看"]);
    press("去看看");
    expect(host.querySelector("h2")?.textContent).toBe("复核");
  });
});

describe("看一个没跑的", () => {
  const open = (id: string) => act(() => useFlowFocus.getState().go({ at: "flow", id }));
  const inputs = [
    { name: "part", label: "料号", required: true },
    { name: "note", default: "无", required: false },
  ];

  it("跟着项目来的：同意前没有「开始跑」；开始时带上同意的那一份；文件又变了要再看", () => {
    const listed = [flow("x", { approval: "one", source: "project" })];
    show(state({ listed }));
    open("x");
    expect(button("开始跑")).toBeUndefined();
    press("同意");
    press("开始跑");
    expect(did).toHaveBeenLastCalledWith({ do: "start", id: "x", inputs: {}, digest: "one" });
    show(state({ listed, checked: { of: "x", problems: [], approval: "two" } }));
    expect(button("开始跑")).toBeUndefined();
    expect(button("同意")).toBeDefined();
  });

  it("填齐了才核对；核对出跑不了的就不能开始；只带上改过的上限", () => {
    vi.useFakeTimers();
    const listed = [flow("x", { inputs, limits: { steps: 80, tokens: 412_345 } })];
    show(state({ listed }));
    open("x");
    act(() => vi.runAllTimers());
    expect(did).not.toHaveBeenCalled();
    fill(host.querySelector("input[id='flow-input-part']"), "TPS5430");
    act(() => vi.runAllTimers());
    const filled = { part: "TPS5430", note: "无" };
    expect(did.mock.calls).toEqual([[{ do: "check", id: "x", inputs: filled }]]);

    const problems = [{ message: "没有密钥", step: "a", blocking: true }];
    show(state({ listed, checked: { of: "x", problems } }));
    expect(host.textContent).toContain("「a」：没有密钥");
    expect(button("开始跑")?.disabled).toBe(true);

    show(state({ listed, checked: { of: "x", problems: [] } }));
    press("开始跑");
    expect(did).toHaveBeenLastCalledWith({ do: "start", id: "x", inputs: filled });
    fill(host.querySelector("input[name='steps']"), "20");
    press("开始跑");
    expect(did).toHaveBeenLastCalledWith({ do: "start", id: "x", inputs: filled, limits: { steps: 20 } });
  });

  it("点一步看它要做什么，再关上：填了一半的还在", () => {
    const steps = [{ id: "a", kind: "role" as const, role: "lead", text: "画 {{part}}", needs: [] }];
    show(state({ listed: [flow("x", { inputs, steps })] }));
    open("x");
    fill(host.querySelector("input[id='flow-input-part']"), "TPS");
    act(() => host.querySelector<HTMLButtonElement>("[data-step='a']")?.click());
    expect(host.querySelector("aside[aria-label='「a」的情况']")?.textContent).toContain("画 「料号」");
    press("关上");
    expect(host.querySelector<HTMLInputElement>("input[id='flow-input-part']")?.value).toBe("TPS");
    // 关上以后焦点回到那一步，Esc 也能关
    expect(document.activeElement).toBe(host.querySelector("[data-step='a']"));
    act(() => host.querySelector<HTMLButtonElement>("[data-step='a']")?.click());
    act(() => button("关上")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    expect(button("关上")).toBeUndefined();
  });

  it("写错的：列出每一处，没有开始的按钮", () => {
    const problems = [
      { message: "甲", line: 2, blocking: true },
      { message: "乙", step: "a", blocking: true },
    ];
    show(state({ listed: [flow("x", { problems })] }));
    open("x");
    expect(host.textContent).toContain("第 2 行：甲");
    expect(host.textContent).toContain("「a」：乙");
    expect(button("开始跑")).toBeUndefined();
  });
});

describe("跑着的一次", () => {
  const at = (now: WorkflowsState, past: ShownRun[] = []) => {
    act(() => useFlowFocus.getState().go({ at: "run", runId: "r1" }));
    show(now, past);
  };

  it("开始了就翻到运行页；在跑时只有停一下和不跑了，不跑了先问", () => {
    show(state());
    show(state({ run: run(), busy: true }));
    expect(host.querySelector("h2")?.textContent).toBe("复核");
    expect(host.textContent).toContain("请求 3 / 80，用量 2 / 40 万");
    press("停一下");
    expect(did).toHaveBeenLastCalledWith({ do: "pause" });
    expect(button("接着跑")).toBeUndefined();
    press("不跑了");
    expect(did).toHaveBeenCalledTimes(1);
    act(() => [...host.querySelectorAll<HTMLButtonElement>("dialog button")].at(-1)?.click());
    expect(did).toHaveBeenLastCalledWith({ do: "cancel" });
  });

  it("停下来怎么接着，看为什么停", () => {
    at(state({ run: stopped("person") }));
    press("接着跑");
    expect(did).toHaveBeenLastCalledWith({ do: "continue" });
    at(state({ run: stopped("failed", { steps: [step("a", { status: "failed", why: "断网了" })] }) }));
    expect(button("接着跑")).toBeUndefined();
    expect(host.textContent).toContain("因为 failed");
    press("再试一次");
    expect(did).toHaveBeenLastCalledWith({ do: "retry", step: "a" });
    // 要你决定的，在输入框上面答
    at(state({ run: stopped("confirm") }));
    expect(labels()).not.toContain("接着跑");
  });

  it("到上限了：只问到了的那一项，按原来的加一半", () => {
    at(state({ run: stopped("budget", { spent: { requests: 80, tokens: 1000 } }) }));
    expect([...host.querySelectorAll("input")].map((i) => [i.name, i.value])).toEqual([["steps", "120"]]);
    press("加到这么多，接着跑");
    expect(did).toHaveBeenLastCalledWith({ do: "raise", limits: { steps: 120 } });
    // 已经是最多了
    const most = { steps: 500, tokens: 1e6 };
    at(state({ run: stopped("budget", { limits: most, spent: { requests: 500, tokens: 1000 } }) }));
    expect(host.querySelector("input")).toBeNull();
    expect(host.textContent).toContain("最多请求 500 次");
  });

  it("助手重启过：停在那里，没有在做的步骤；能打开就给「接着看」，没有别的动作", () => {
    const past = [{ run: run(), cut: true as const }];
    const unfinished = [{ runId: "r1", id: "x", startedAt: new Date().toISOString() }];
    at(state({ unfinished }), past);
    expect(host.textContent).toContain("助手重新启动了");
    expect(host.textContent).not.toContain("正在做");
    expect(labels().slice(0, 2)).toEqual(["回到流程列表", "接着看"]);
    expect(labels()).not.toContain("不跑了");
    press("接着看");
    expect(did).toHaveBeenLastCalledWith({ do: "resume", runId: "r1" });
  });

  it("打开上次没跑完的，角色后来变了：再看一遍，同意了才接着", () => {
    const steps = [{ id: "a", kind: "role" as const, text: "画", needs: [] }];
    const checked = { of: "r1", problems: [], steps, limits, approval: "new" };
    act(() => useFlowFocus.getState().go({ at: "resume", runId: "r1" }));
    show(state({ unfinished: [{ runId: "r1", id: "x", startedAt: "" }], listed: [flow("x")], checked }));
    expect(host.textContent).toContain("和你开始时看过的不一样了");
    press("同意");
    expect(did).toHaveBeenLastCalledWith({ do: "resume", runId: "r1", digest: "new" });
  });
});

describe("对话里", () => {
  const ok = step("ok", {
    kind: "confirm",
    label: "看一眼",
    text: "可以往下做吗？",
    status: "asking",
    runs: 2,
    needs: ["a"],
    redo: { step: "a", times: 1 },
  });
  const asking = (over: Partial<Parameters<typeof FlowAsk>[0]> = {}) => {
    const now = stopped("confirm", { steps: [step("a", { status: "done", label: "画图" }), ok] });
    const props = { step: ok, run: now, chatting: false, notBefore: 0, act: did, onAnswered: () => {} };
    render(createElement(FlowAsk, { ...props, ...over }));
  };

  it("确认卡：写问题原话和前面的结果；带上看到的是第几次问和写的话", () => {
    asking();
    expect(host.textContent).toContain("可以往下做吗？");
    expect(host.textContent).toContain("画图：已完成");
    fill(host.querySelector("textarea"), " 线太细 ");
    press("退回修改");
    expect(did).toHaveBeenLastCalledWith({
      do: "answer",
      step: "ok",
      asked: 2,
      choice: "redo",
      note: "线太细",
    });
    press("同意，往下走");
    expect(did).toHaveBeenLastCalledWith(expect.objectContaining({ choice: "approve" }));
  });

  it("退满了没有「退回」；助手在做事时答不了；刚答完上一张的连点不算", () => {
    const run = stopped("confirm", { rounds: [{ step: "a", by: "person", count: 1 }] });
    asking({ run });
    expect(button("退回修改")).toBeUndefined();
    expect(host.textContent).toContain("不能再退回了");
    asking({ chatting: true });
    expect(button("同意，往下走")?.disabled).toBe(true);
    asking({ notBefore: Number.POSITIVE_INFINITY });
    press("同意，往下走");
    expect(did).not.toHaveBeenCalled();
  });

  it("每步一行，点了到流程页看那一步", () => {
    render(createElement(FlowTrail, { run: run() }));
    expect([...host.querySelectorAll("li")].map((li) => li.textContent)).toEqual(["a正在做", "b还没到"]);
    act(() => host.querySelectorAll("button")[1]?.click());
    expect(useFlowFocus.getState()).toMatchObject({
      view: { at: "run", runId: "r1" },
      step: "b",
      opened: true,
    });
    render(createElement(FlowTrail, { run: run(), cut: true }));
    expect(host.textContent).toContain("a停了，接着跑时重做");
  });
});
