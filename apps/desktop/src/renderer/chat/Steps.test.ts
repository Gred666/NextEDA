import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { modelLabel } from "../../shared/settings";
import { Guide } from "../guide/Guide";
import type { GuideStep } from "../guide/steps";
import type { AgentPart } from "./chat-state";
import { Steps } from "./Steps";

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
