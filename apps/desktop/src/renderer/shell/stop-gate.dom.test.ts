// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProjectView } from "../../shared/project";
import { type ChatState, chatReducer, initialChatState } from "../chat/chat-state";
import { SettingsDialog } from "../settings/SettingsDialog";
import { atStake, type Leaving, STOP_WAIT_MS, stopWords, useStopGate } from "./StopGate";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const trusted: ProjectView = { dir: "D:/p", trusted: true };
const readonly: ProjectView = { dir: "D:/p", trusted: false };
const ready: ChatState = {
  ...initialChatState,
  worker: { phase: "ready", host: { state: "connected", tools: 1 } },
};
const running = chatReducer(ready, { type: "send", turnId: "t1", text: "慢慢做" });
const stepped = chatReducer(running, {
  type: "server",
  messages: [
    {
      type: "turn/event",
      turnId: "t1",
      event: { kind: "tool", callId: 0, name: "read", input: "{}" },
    },
  ],
});
const ended = chatReducer(running, {
  type: "server",
  messages: [{ type: "turn/end", turnId: "t1", outcome: "done" }],
});
/** 界面上点授权弹的卡不属于任何一轮 */
const askingAlone = chatReducer(ready, {
  type: "server",
  messages: [
    {
      type: "decision/request",
      id: "d1",
      turnId: null,
      category: "host_confirmation",
      action: "plugins_authorize",
      summary: "授权插件",
    },
  ],
});

describe("有没有东西会丢", () => {
  it("没有一轮在跑、也没有等回答的卡：不问", () => {
    expect(atStake(ready, trusted)).toBeNull();
    expect(atStake(ended, trusted)).toBeNull();
  });
  it("开着的决定卡算有事在做，哪怕它不属于任何一轮", () => {
    expect(atStake(askingAlone, trusted)).toMatchObject({ turn: false });
  });
  it("只有信任了、又连得上的项目才保存对话", () => {
    expect(atStake(running, trusted)?.saved).toBe(true);
    expect(atStake(running, readonly)?.saved).toBe(false);
    expect(atStake(running, { dir: null, trusted: false })?.saved).toBe(false);
    const unconnected = { ...running, worker: { phase: "ready", host: { state: "failed", message: "x" } } };
    expect(atStake(unconnected as ChatState, trusted)?.saved).toBe(false);
  });
});

describe("问的话", () => {
  const body = (state: ChatState, project: ProjectView, leaving: Leaving) =>
    stopWords(leaving, atStake(state, project) ?? { turn: false, stepped: false, saved: false }).body;

  it("做过一步、对话有保存，才说「继续」接得上", () => {
    expect(body(stepped, trusted, "switch")).toContain("以后打开这个项目，说「继续」可以接着做");
    expect(body(stepped, trusted, "settings")).toContain("保存后说「继续」可以接着做");
    expect(body(stepped, trusted, "readonly")).toContain("重新信任这个项目后");
  });
  it("一步还没做完：那句话没进对话，不说「继续」", () => {
    expect(body(running, trusted, "switch")).toContain("要重新说");
    expect(body(running, trusted, "switch")).not.toContain("继续");
  });
  it("没保存的对话说清会丢，不说「继续」", () => {
    for (const leaving of ["switch", "close", "trust", "settings", "quit"] as const) {
      expect(body(stepped, readonly, leaving)).toContain("这段对话没有保存，停下后就丢了");
      expect(body(stepped, readonly, leaving)).not.toContain("继续");
    }
  });
});

// 主进程那一头：要关窗口时叫 `close`
const closing = {
  stake: undefined as boolean | undefined,
  close: () => {},
  agree: vi.fn(),
};
const bridge = {
  setStake: (stake: boolean) => {
    closing.stake = stake;
  },
  onAsk: (ask: () => void) => {
    closing.close = ask;
    return () => {
      closing.close = () => {};
    };
  },
  agree: closing.agree,
};

let gate: ReturnType<typeof useStopGate>;
function Harness({ state, cancel }: { state: ChatState; cancel: () => void }) {
  gate = useStopGate({ state, cancel }, trusted);
  return gate.dialog;
}

describe("停下再做", () => {
  beforeAll(() => {
    // jsdom 没有实现模态对话框；真实浏览器里 close() 会派发 close 事件
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      if (!this.open) return;
      this.open = false;
      this.dispatchEvent(new Event("close"));
    };
  });
  beforeEach(() => {
    vi.useFakeTimers();
    closing.agree.mockReset();
    Object.assign(window, { nexteda: { closing: bridge } });
  });
  afterEach(() => {
    vi.useRealTimers();
    document.body.textContent = "";
  });

  function mount(initial: ChatState) {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const cancel = vi.fn();
    const show = (state: ChatState) => act(() => root.render(createElement(Harness, { state, cancel })));
    show(initial);
    const answered = vi.fn();
    const ask = async () => {
      await act(async () => {
        void gate.ask("switch").then(answered);
      });
    };
    const press = async (label: string) => {
      await act(async () => {
        [...host.querySelectorAll("button")].find((b) => b.textContent === label)?.click();
      });
    };
    const unmount = () => act(() => root.unmount());
    return { host, show, ask, press, unmount, cancel, answered };
  }
  const askedToClose = () => act(async () => void closing.close());
  const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));

  it("没有一轮在跑：马上做，不弹框", async () => {
    const g = mount(ready);
    await g.ask();
    expect(g.answered).toHaveBeenCalledWith(true);
    expect(g.host.querySelector("dialog")).toBeNull();
  });
  it("选「先不换」：不停这一轮，也不做", async () => {
    const g = mount(running);
    await g.ask();
    await g.press("先不换");
    expect(g.answered).toHaveBeenCalledWith(false);
    expect(g.cancel).not.toHaveBeenCalled();
    expect(g.host.querySelector("dialog")).toBeNull();
  });
  it("确认：先停这一轮，等它结束才做", async () => {
    const g = mount(running);
    await g.ask();
    await g.press("停下并换项目");
    expect(g.cancel).toHaveBeenCalledOnce();
    expect(g.answered).not.toHaveBeenCalled();
    expect(g.host.querySelector("[role=status]")?.textContent).toContain("正在停下");
    g.show(ended);
    await tick(0);
    expect(g.answered).toHaveBeenCalledWith(true);
    expect(g.host.querySelector("dialog")).toBeNull();
  });
  it("关窗口：有东西会丢才报上去；先不关就不关，停下来了才关", async () => {
    const g = mount(ready);
    expect(closing.stake).toBe(false);
    g.show(running);
    expect(closing.stake).toBe(true);
    await askedToClose();
    expect(g.host.querySelector("h2")?.textContent).toBe("停下正在做的事，关掉窗口吗？");
    // 又点了一次关闭：还是这一个框
    await askedToClose();
    expect(g.host.querySelectorAll("dialog")).toHaveLength(1);
    await g.press("先不关");
    expect(g.cancel).not.toHaveBeenCalled();

    await askedToClose();
    await g.press("停下并关掉");
    expect(closing.agree).not.toHaveBeenCalled();
    g.show(ended);
    await tick(0);
    expect(closing.agree).toHaveBeenCalledOnce();
    expect(closing.stake).toBe(false);
    // 主进程来问的路上这一轮做完了：不弹框，直接关
    await askedToClose();
    expect(closing.agree).toHaveBeenCalledTimes(2);
  });
  it("整个界面出错被卸掉：没人能答了，不再拦着窗口", () => {
    const g = mount(running);
    expect(closing.stake).toBe(true);
    g.unmount();
    expect(closing.stake).toBe(false);
  });
  it("停不下来：等几秒后照做", async () => {
    const g = mount(running);
    await g.ask();
    await g.press("停下并换项目");
    await tick(STOP_WAIT_MS - 1);
    expect(g.answered).not.toHaveBeenCalled();
    // 这期间界面照常刷新，不能把等的时间重新算起
    g.show({ ...running, cancelling: true });
    await tick(1);
    expect(g.answered).toHaveBeenCalledWith(true);
  });
  it("框开着时这一轮自己做完了：框不收，确认后直接做，不再发停止", async () => {
    const g = mount(running);
    await g.ask();
    g.show(ended);
    expect(g.answered).not.toHaveBeenCalled();
    expect(g.host.querySelector("h2")?.textContent).toBe("停下正在做的事，换项目吗？");
    await g.press("停下并换项目");
    expect(g.cancel).not.toHaveBeenCalled();
    expect(g.answered).toHaveBeenCalledOnce();
    expect(g.answered).toHaveBeenCalledWith(true);
  });
  it("已有确认框开着时再触发别的动作：直接拒绝新请求，不顶掉原框也不悬空前一个 Promise", async () => {
    const g = mount(running);
    await g.ask();
    const second = vi.fn();
    await act(async () => {
      void gate.ask("close").then(second);
    });
    expect(second).toHaveBeenCalledWith(false);
    expect(g.host.querySelector("h2")?.textContent).toBe("停下正在做的事，换项目吗？");

    // 即使这一轮刚好自己结束，只要前一个框还开着，也不能绕过它直接放行
    g.show(ended);
    const third = vi.fn();
    await act(async () => {
      void gate.ask("readonly").then(third);
    });
    expect(third).toHaveBeenCalledWith(false);
    expect(g.host.querySelector("h2")?.textContent).toBe("停下正在做的事，换项目吗？");

    await g.press("先不换");
    expect(g.answered).toHaveBeenCalledOnce();
    expect(g.answered).toHaveBeenCalledWith(false);
  });
  it("卡一摆出来，「会丢」就已经报上去了：没有能不问就关掉的空档", async () => {
    vi.useRealTimers();
    // 不经 act：它会把画完以后才做的事也一起做完，看不出先后
    const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    env.IS_REACT_ACT_ENVIRONMENT = false;
    closing.stake = false;
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    try {
      const whenSeen = new Promise<boolean | undefined>((resolve) => {
        new MutationObserver(() => resolve(closing.stake)).observe(host, { childList: true });
      });
      const gateOf = createElement(Harness, { state: askingAlone, cancel: vi.fn() });
      root.render(createElement("div", null, "一张卡", gateOf));
      expect(await whenSeen).toBe(true);
    } finally {
      root.unmount();
      env.IS_REACT_ACT_ENVIRONMENT = true;
    }
  });
  it("连续两次同步提交确认，只发一次停止，且停止期间按 Esc 被拦住", async () => {
    const g = mount(running);
    await g.ask();
    const form = g.host.querySelector("form") as HTMLFormElement;
    const dlg = g.host.querySelector("dialog") as HTMLDialogElement;
    await act(async () => {
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    expect(g.cancel).toHaveBeenCalledOnce();
    const cancelEv = new Event("cancel", { cancelable: true });
    await act(async () => {
      dlg.dispatchEvent(cancelEv);
    });
    expect(cancelEv.defaultPrevented).toBe(true);
    expect(g.answered).not.toHaveBeenCalled();
    g.show(ended);
    await tick(0);
    expect(g.answered).toHaveBeenCalledOnce();
    expect(g.answered).toHaveBeenCalledWith(true);
  });
  it("SettingsDialog 等待 beforeSave 期间再次提交不会重入保存", async () => {
    const save = vi.fn().mockResolvedValue({ ok: true });
    let resolveAsk!: (go: boolean) => void;
    const beforeSave = vi.fn(
      () =>
        new Promise<boolean>((r) => {
          resolveAsk = r;
        }),
    );
    const onClose = vi.fn();
    const prev = (window as unknown as { nexteda?: unknown }).nexteda;
    (window as unknown as { nexteda: unknown }).nexteda = {
      appInfo: vi.fn().mockResolvedValue({ version: "0.0.0" }),
      notices: vi.fn().mockResolvedValue({ state: "missing", reason: "none" }),
      openExternal: vi.fn(),
      settings: {
        get: vi.fn().mockResolvedValue({
          settings: { lead: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" } },
          keys: { anthropic: false, openai: false, google: false, custom: false },
          envKeys: { anthropic: false, openai: false, google: false, custom: false },
          encryption: { available: true },
        }),
        save,
      },
    };
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    try {
      await act(async () => {
        root.render(createElement(SettingsDialog, { beforeSave, onClose }));
      });
      const form = host.querySelector("form") as HTMLFormElement;
      await act(async () => {
        form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
        form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      expect(beforeSave).toHaveBeenCalledOnce();
      await act(async () => {
        resolveAsk(true);
      });
      expect(save).toHaveBeenCalledOnce();
      expect(onClose).toHaveBeenCalledOnce();
    } finally {
      act(() => root.unmount());
      (window as unknown as { nexteda?: unknown }).nexteda = prev;
    }
  });
});
