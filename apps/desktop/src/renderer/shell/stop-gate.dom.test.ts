// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProjectView } from "../../shared/project";
import { type ChatState, chatReducer, initialChatState } from "../chat/chat-state";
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
    for (const leaving of ["switch", "close", "trust", "settings"] as const) {
      expect(body(stepped, readonly, leaving)).toContain("这段对话没有保存，停下后就丢了");
      expect(body(stepped, readonly, leaving)).not.toContain("继续");
    }
  });
});

let gate: ReturnType<typeof useStopGate>;
function Harness({ state, cancel }: { state: ChatState; cancel: () => void }) {
  gate = useStopGate({ state, cancel }, trusted);
  return gate.dialog;
}

describe("停下再做", () => {
  beforeAll(() => {
    // jsdom 没有实现模态对话框
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };
  });
  beforeEach(() => vi.useFakeTimers());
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
    return { host, show, ask, press, cancel, answered };
  }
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
    expect(g.answered).toHaveBeenCalledWith(true);
  });
});
