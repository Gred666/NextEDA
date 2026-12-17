import { describe, expect, it } from "vitest";
import { AGENT_PORT_WINDOW_MESSAGE, type ServerMessage, type WorkerState } from "../../shared/agent-protocol";
import type { AgentBridge } from "../../shared/bridge";
import { connectAgent, type PortEvent, type PortLike } from "./agent-connection";

class FakePort implements PortLike {
  sent: unknown[] = [];
  closed = false;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  postMessage(message: unknown) {
    this.sent.push(message);
  }
  close() {
    this.closed = true;
  }
  emit(data: unknown) {
    this.onmessage?.({ data });
  }
}

function setup() {
  const win = new (class {
    listeners = new Set<(e: PortEvent) => void>();
    addEventListener(_t: "message", l: (e: PortEvent) => void) {
      this.listeners.add(l);
    }
    removeEventListener(_t: "message", l: (e: PortEvent) => void) {
      this.listeners.delete(l);
    }
    post(event: Partial<PortEvent>) {
      for (const l of this.listeners)
        l({ source: this, data: { channel: AGENT_PORT_WINDOW_MESSAGE }, ports: [], ...event });
    }
  })();
  const calls = { connect: 0, unsub: 0 };
  let stateListener: ((s: WorkerState) => void) | undefined;
  const bridge: AgentBridge = {
    connect: () => void calls.connect++,
    restart: async () => {},
    onState: (l) => {
      stateListener = l;
      return () => void calls.unsub++;
    },
  };
  const batches: ServerMessage[][] = [];
  const states: WorkerState[] = [];
  const frames: (() => void)[] = [];
  const conn = connectAgent(
    bridge,
    win,
    { onState: (s) => states.push(s), onMessages: (b) => batches.push(b) },
    (f) => frames.push(f),
  );
  return {
    win,
    calls,
    bridge,
    batches,
    states,
    frames,
    conn,
    pushState: (s: WorkerState) => stateListener?.(s),
  };
}
const msg = (n: number): ServerMessage => ({
  type: "turn/event",
  turnId: "t",
  event: { kind: "text", text: String(n) },
});

describe("connectAgent", () => {
  it("先挂监听再 connect；状态原样交出", () => {
    const { calls, win, pushState, states } = setup();
    expect(win.listeners.size).toBe(1);
    expect(calls.connect).toBe(1);
    pushState({ phase: "ready", host: { state: "none" } });
    expect(states).toEqual([{ phase: "ready", host: { state: "none" } }]);
  });

  it("一帧内的消息合成一批交出，每帧只排一次", () => {
    const { win, frames, batches } = setup();
    const port = new FakePort();
    win.post({ ports: [port] });
    for (let n = 0; n < 50; n++) port.emit(msg(n));
    expect(frames).toHaveLength(1);
    frames[0]?.();
    expect(batches).toHaveLength(1);
    expect(batches[0]).toHaveLength(50);
    port.emit(msg(50));
    expect(frames).toHaveLength(2);
  });

  it("不是预加载转来的消息一概不认：来源不对、消息名不对、没带端口", () => {
    const { win, frames } = setup();
    const evil = new FakePort();
    win.post({ source: {}, ports: [evil] });
    win.post({ data: { channel: "other" }, ports: [evil] });
    win.post({ ports: [] });
    evil.emit(msg(1));
    expect(frames).toHaveLength(0);
    expect(evil.onmessage).toBeNull();
  });

  it("换新端口：旧端口先把尾巴交出再关，旧端口之后的消息丢掉", () => {
    const { win, batches, conn } = setup();
    const a = new FakePort();
    const b = new FakePort();
    win.post({ ports: [a] });
    a.emit(msg(1));
    win.post({ ports: [b] });
    expect(a.closed).toBe(true);
    expect(batches).toEqual([[msg(1)]]);
    a.emit(msg(2));
    conn.send({ type: "turn/cancel", turnId: "t" });
    expect(b.sent).toEqual([{ type: "turn/cancel", turnId: "t" }]);
  });

  it("dispose 退订、关端口，不再交消息", () => {
    const { win, calls, frames, batches, conn } = setup();
    const port = new FakePort();
    win.post({ ports: [port] });
    port.emit(msg(1));
    conn.dispose();
    frames[0]?.();
    expect(batches).toEqual([]);
    expect(port.closed).toBe(true);
    expect(calls.unsub).toBe(1);
    expect(win.listeners.size).toBe(0);
  });
});
