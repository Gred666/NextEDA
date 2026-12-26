import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { modelLabel } from "../../shared/settings";
import { Guide } from "../guide/Guide";
import type { GuideStep } from "../guide/steps";
import { ChatPane, grouped } from "./ChatPane";
import { type AgentPart, initialChatState } from "./chat-state";
import { Steps } from "./Steps";
import { ToolCall } from "./ToolCall";

type Tool = Extract<AgentPart, { type: "tool" }>;
const tool = (callId: number, over: Partial<Tool> = {}): Tool => ({
  type: "tool",
  callId,
  name: "nexteda_eda_jlceda__jlceda_apply_changes",
  input: "{}",
  result: { isError: false, text: "{}" },
  ...over,
});
const steps = (tools: Tool[], live = false) =>
  renderToStaticMarkup(createElement(Steps, { tools, live, asking: false }));

describe("挨着的工具调用", () => {
  it("做完收成一行：做什么、用了多久、几步；默认收着", () => {
    const out = steps([
      tool(0, { startedAt: 1_000, endedAt: 20_000 }),
      tool(1, { startedAt: 20_000, endedAt: 66_000 }),
    ]);
    expect(out).toContain("改图用了 1 分 5 秒，共 2 步");
    expect(out).toContain("<details");
    expect(out).not.toContain("<details open");
    expect(out).not.toContain("步没做成");
  });
  it("不到一秒或没有时间的只说几步", () => {
    expect(steps([tool(0), tool(1)])).toContain("做了 2 步");
  });
  it("没做成的几步写在收起来的那一行上", () => {
    const out = steps([
      tool(0, { blocked: "不许" }),
      tool(1, { result: { isError: true, text: "x" } }),
      tool(2),
    ]);
    expect(out).toContain("2 步没做成");
  });
  it("并行时后面的步先做完、前面还在做：不另出「正在处理」", () => {
    const state = {
      ...initialChatState,
      items: [
        {
          kind: "agent" as const,
          id: "t1",
          parts: [tool(0, { result: undefined }), tool(1)],
          status: "streaming" as const,
          thinking: false,
        },
      ],
    };
    const chat = { state } as unknown as Parameters<typeof ChatPane>[0]["chat"];
    const out = renderToStaticMarkup(
      createElement(ChatPane, {
        chat,
        keyMissing: false,
        model: null,
        onOpenSettings: () => {},
        solo: true,
        home: null,
      }),
    );
    expect(out).not.toContain("正在处理");
  });
  it("停下时还没返回的一步不转圈，写明停下了", () => {
    const running = steps([tool(0, { result: undefined })]);
    const stopped = steps([tool(0, { result: undefined, stopped: true })]);
    expect(stopped).toContain("停下时还没有结果");
    expect(running).toContain("signal");
    expect(stopped).not.toContain("signal");
  });
  it("后面已经有别的内容、但这一串里还有一步在做：不收起来", () => {
    expect(steps([tool(0, { result: undefined }), tool(1)])).not.toContain("做了 2 步");
    expect(steps([tool(0, { result: undefined, stopped: true }), tool(1)])).toContain("做了 2 步");
  });
  it("还在做，或只有一步：直接列出来", () => {
    expect(steps([tool(0), tool(1, { result: undefined })], true)).not.toContain("共 2 步");
    expect(steps([tool(0)])).not.toContain("做了 1 步");
  });
});

describe("开始之前", () => {
  const list: GuideStep[] = [
    { id: "key", title: "甲", text: "做完的", mark: "pass", done: true, actions: [] },
    {
      id: "project",
      title: "乙",
      text: "卡住的",
      mark: "none",
      done: false,
      actions: [{ id: "open-project", label: "选项目文件夹", primary: true }],
    },
    { id: "eda", title: "丙", text: "后面的", mark: "none", done: false, actions: [] },
  ];
  const guide = (all: boolean) =>
    renderToStaticMarkup(createElement(Guide, { steps: list, all, onAction: () => {} }));
  it("对话里只说现在卡住的那一件，带它的按钮", () => {
    const out = guide(false);
    expect(out).toContain("卡住的");
    expect(out).toContain("选项目文件夹");
    expect(out).not.toContain("做完的");
    expect(out).not.toContain("后面的");
  });
  it("首页列出没做完的；打开项目的按钮首页已经有了，不放第二个", () => {
    const out = guide(true);
    expect(out).toContain("后面的");
    expect(out).not.toContain("做完的");
    expect(out).not.toContain("选项目文件夹");
  });
});

it("模型写给人看的名字，认不出的写 ID", () => {
  expect(modelLabel("claude-sonnet-5-6")).toBe("Claude Sonnet 5.6");
  expect(modelLabel("my-local-model")).toBe("my-local-model");
});

describe("问过你的那一步", () => {
  const decision = (state: "pending" | "approved" | "declined" | "expired") =>
    ({ type: "decision", id: "d1", category: "native_eda_write", action: "x", summary: "s", state }) as const;
  const asked = (state: Parameters<typeof decision>[0], over: Partial<Tool> = {}, live = false) =>
    renderToStaticMarkup(
      createElement(ToolCall, {
        tool: tool(1, over),
        decision: { state, title: "把改动写进你的工程", live },
      }),
    );

  it("和问它的决定并成一组，前面做过的步骤不受影响", () => {
    const parts: AgentPart[] = [tool(0), tool(1), decision("approved"), tool(2)];
    expect(grouped(parts).map((g) => g.map((p) => p.type))).toEqual([
      ["tool"],
      ["tool", "decision"],
      ["tool"],
    ]);
    // 不挨着工具调用的决定（界面上点授权弹出的）自己一行
    expect(grouped([{ type: "text", text: "a" }, decision("pending")])).toHaveLength(2);
  });

  it("一行说清：同意了做完没有、没做成、没同意、还在等、停下了", () => {
    expect(asked("approved")).toContain("你同意了：把改动写进你的工程");
    expect(asked("approved")).toContain("做完了");
    expect(asked("approved", { result: { isError: true, text: "x" } })).toContain("没做成");
    expect(asked("approved", { result: { isError: true, text: "x" } })).not.toContain("做完了");
    expect(asked("approved", { result: undefined }, true)).toContain("正在做");
    expect(asked("approved", { result: undefined })).toContain("停下时还没有结果");
    for (const [state, text] of [
      ["declined", "你拒绝了，没有执行：把改动写进你的工程"],
      ["expired", "已失效，没有执行：把改动写进你的工程"],
      ["pending", "等你决定：把改动写进你的工程"],
    ] as const) {
      const out = asked(state, { result: undefined }, true);
      expect(out).toContain(text);
      expect(out).not.toContain("做完了");
      expect(out).not.toContain("正在做");
    }
  });
});
