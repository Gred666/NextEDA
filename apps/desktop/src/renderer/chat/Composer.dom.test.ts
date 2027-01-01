// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import type { ServerMessage } from "../../shared/agent-protocol";
import { MAX_INPUT_CHARS } from "../../shared/paste";
import { ChatPane } from "./ChatPane";
import { type ChatAction, chatReducer, initialChatState } from "./chat-state";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    disconnect() {}
  },
);

function mount(more: ServerMessage[] = []) {
  const flow = vi.fn();
  const ready: ChatAction[] = [
    { type: "worker", state: { phase: "ready", host: { state: "none" } } },
    { type: "server", messages: [{ type: "hello", transcript: [] }, ...more] },
  ];
  const send = vi.fn();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  let state = ready.reduce(chatReducer, initialChatState);
  const say = (messages: ServerMessage[]) => {
    if (messages.length > 0) state = chatReducer(state, { type: "server", messages });
    act(() =>
      root.render(
        createElement(ChatPane, {
          chat: { state, send, flow } as unknown as Parameters<typeof ChatPane>[0]["chat"],
          keyMissing: false,
          model: null,
          onOpenSettings: () => {},
          solo: true,
          home: null,
        }),
      ),
    );
  };
  say([]);
  const paste = (text: string) =>
    act(() => {
      const event = Object.assign(new Event("paste", { bubbles: true, cancelable: true }), {
        clipboardData: { getData: () => text },
      });
      host.querySelector("textarea")?.dispatchEvent(event);
    });
  const find = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent === text);
  const button = (label: string) =>
    [...host.querySelectorAll("button")].find((b) => b.getAttribute("aria-label")?.startsWith(label));
  const field = () => host.querySelector<HTMLTextAreaElement>("textarea[data-composer]");
  const type = (text: string, into = field()) =>
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(into, text);
      into?.dispatchEvent(new Event("input", { bubbles: true }));
    });
  return {
    send,
    flow,
    say,
    find,
    field,
    /** 流程的确认卡上写意见的地方 */
    note: () => host.querySelector<HTMLTextAreaElement>("textarea:not([data-composer])"),
    paste,
    type,
    button,
    alert: () => host.querySelector('[role="alert"]')?.textContent,
  };
}

it("几段粘贴合起来超过一句话的上限：发不出去，说清怎么办，贴的一段不丢；去掉一段就能发", () => {
  const { send, paste, type, button, alert } = mount();
  const half = "网".repeat(MAX_INPUT_CHARS / 2);
  paste(half);
  paste(half);
  expect([alert(), button("发送")?.disabled]).toEqual([undefined, false]);
  type("看");
  expect(alert()).toContain("现在有 1,000,001 字。");
  type("");
  paste("多".repeat(2001));
  expect(alert()).toContain("一句话最多 1,000,000 字，现在有 1,002,001 字。");
  expect(button("发送")?.disabled).toBe(true);
  act(() => button("发送")?.form?.requestSubmit());
  expect(send).not.toHaveBeenCalled();
  act(() => button("去掉粘贴的内容（500,000 字）")?.click());
  expect(alert()).toBeUndefined();
  act(() => button("发送")?.click());
  expect(send).toHaveBeenCalledWith("", [half, "多".repeat(2001)]);
});

it("流程在跑：输入框锁着并说怎么解开，提交不出去，按钮停的是流程；停下来就解开", () => {
  const limits = { steps: 10, tokens: 1000 };
  const spent = { requests: 0, tokens: 0 };
  const run = { runId: "r", name: "画完先问", status: "running", limits, spent, rounds: [], steps: [] };
  const workflows = (busy: boolean) =>
    ({
      type: "workflows",
      state: { listed: [], skipped: [], projectOff: false, unfinished: [], run, ...(busy ? { busy } : {}) },
    }) as unknown as ServerMessage;

  const locked = mount([workflows(true)]);
  expect(locked.field()?.readOnly).toBe(true);
  expect(locked.field()?.placeholder).toBe("流程在跑，停一下才能说话");
  locked.paste("多".repeat(2001));
  expect(locked.button("去掉粘贴的内容")).toBeUndefined();
  act(() => locked.field()?.form?.requestSubmit());
  expect(locked.send).not.toHaveBeenCalled();
  expect(locked.button("发送")).toBeUndefined();
  act(() => locked.button("停一下流程")?.click());
  expect(locked.flow).toHaveBeenCalledWith({ do: "pause" });

  const open = mount([workflows(false)]);
  expect(open.field()?.readOnly).toBe(false);
  expect(open.button("停")).toBeUndefined();

  // 「停」按完，同一个地方就是「发送」：连点的第二下不能把写了一半的话发出去
  open.type("写了一半");
  const click = (detail: number) =>
    act(() => {
      const event = new MouseEvent("click", { bubbles: true, cancelable: true, detail });
      open.button("发送")?.dispatchEvent(event);
    });
  click(2);
  expect(open.send).not.toHaveBeenCalled();
  click(1);
  expect(open.send).toHaveBeenCalledWith("写了一半", []);
});

it("流程在问你，助手也有一件要你决定：先答助手的，流程那张写了一半的意见留着", () => {
  const limits = { steps: 10, tokens: 1000 };
  const ok = { id: "ok", kind: "confirm", text: "行吗", needs: [], redo: { step: "a", times: 1 } };
  const steps = [{ ...ok, status: "asking", runs: 1, requests: 0, tokens: 0, calls: [] }];
  const spent = { requests: 0, tokens: 0 };
  const run = { runId: "r", name: "画完先问", status: "paused", limits, spent, rounds: [], steps };
  const state = { listed: [], skipped: [], projectOff: false, unfinished: [], run };
  const view = mount([{ type: "workflows", state } as unknown as ServerMessage]);
  const note = view.note();
  if (!note) throw new Error("没有写意见的地方");
  view.type("线太细", note);
  HTMLDialogElement.prototype.showModal = () => {};
  act(() => view.find("不跑了")?.click());
  const card = {
    id: "d1",
    turnId: null,
    category: "host_confirmation",
    action: "改图",
    summary: "改图",
  } as const;
  view.say([{ type: "decision/request", ...card }]);
  expect(view.note()?.closest("[hidden]")).not.toBeNull();
  // 开着的弹窗不能跟着收起来：看不见，却还挡着整个窗口
  expect(view.find("先留着")?.closest("[hidden]")).toBeNull();
  view.say([{ type: "decision/closed", id: "d1" }]);
  expect(view.note()?.closest("[hidden]")).toBeNull();
  expect(view.note()?.value).toBe("线太细");
});
