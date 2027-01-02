import { describe, expect, it } from "vitest";
import { type ChatState, initialChatState } from "../chat/chat-state";
import { chatStatus, statusText, whenText } from "./recent-text";

type Agent = Extract<ChatState["items"][number], { kind: "agent" }>;
const agent = (status: Agent["status"], parts: Agent["parts"] = []): Agent => ({
  kind: "agent",
  id: status,
  parts,
  status,
  thinking: false,
});
const card = { type: "decision", id: "d", state: "pending" } as unknown as Agent["parts"][number];
const state = (items: ChatState["items"], activeTurnId: string | null = null): ChatState => ({
  ...initialChatState,
  items,
  activeTurnId,
});

describe("statusText", () => {
  it("正在做的不写成「上次没做完」；没聊过的看记下的", () => {
    expect(statusText("answered", "working")).toBe("正在做");
    expect(statusText("working", null)).toBe("上次没做完");
    expect(statusText("working", "answered")).toBe("聊过，没有等你的事");
  });
});

describe("chatStatus", () => {
  it("没聊过不下结论", () => {
    expect(chatStatus(state([]))).toBeNull();
    expect(chatStatus(state([{ kind: "note", id: "n", text: "x" }]))).toBeNull();
  });

  it("有卡在等就是等你决定，哪怕那一轮还在跑", () => {
    expect(chatStatus(state([agent("streaming", [card])], "t"))).toBe("waiting");
  });

  it("按最后一轮的结局", () => {
    expect(chatStatus(state([agent("streaming")], "t"))).toBe("working");
    expect(chatStatus(state([agent("failed"), agent("done")]))).toBe("answered");
    expect(chatStatus(state([agent("done"), agent("failed")]))).toBe("failed");
    expect(chatStatus(state([agent("aborted")]))).toBe("stopped");
  });
});

describe("whenText", () => {
  const now = new Date(2026, 0, 1, 9, 0).getTime();
  const at = (...d: [number, number, number, number, number]) => whenText(new Date(...d).getTime(), now);

  it("今天、昨天、更早、跨年", () => {
    expect(at(2026, 0, 1, 8, 5)).toBe("今天 08:05");
    expect(at(2025, 11, 31, 23, 59)).toBe("昨天");
    expect(at(2025, 11, 30, 12, 0)).toBe("2025 年 12 月 30 日");
    expect(whenText(new Date(2026, 2, 3).getTime(), new Date(2026, 5, 1).getTime())).toBe("3 月 3 日");
  });
});
