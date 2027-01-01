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
  act(() =>
    createRoot(host).render(
      createElement(ChatPane, {
        chat: { state: ready.reduce(chatReducer, initialChatState), send, flow } as unknown as Parameters<
          typeof ChatPane
        >[0]["chat"],
        keyMissing: false,
        model: null,
        onOpenSettings: () => {},
        solo: true,
        home: null,
      }),
    ),
  );
  const paste = (text: string) =>
    act(() => {
      const event = Object.assign(new Event("paste", { bubbles: true, cancelable: true }), {
        clipboardData: { getData: () => text },
      });
      host.querySelector("textarea")?.dispatchEvent(event);
    });
  const button = (label: string) =>
    [...host.querySelectorAll("button")].find((b) => b.getAttribute("aria-label")?.startsWith(label));
  const type = (text: string) =>
    act(() => {
      const field = host.querySelector("textarea");
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field, text);
      field?.dispatchEvent(new Event("input", { bubbles: true }));
    });
  const field = () => host.querySelector("textarea");
  return {
    send,
    flow,
    field,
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
});
