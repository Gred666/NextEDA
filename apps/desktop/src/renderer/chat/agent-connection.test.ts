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
    /** 监督者的顺序：先发「就绪」，再交端口 */
    readyWith: (p: PortLike) => {
      stateListener?.({ phase: "ready", host: { state: "none" } });
      win.post({ ports: [p] });
    },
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
    const { frames, batches, readyWith } = setup();
    const port = new FakePort();
    readyWith(port);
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

  it("Worker 换进程：先交出旧端口的尾巴再关掉它，旧端口之后的消息丢掉，发的话走新端口", () => {
    const { batches, frames, conn, pushState, readyWith } = setup();
    const old = new FakePort();
    readyWith(old);
    old.emit(msg(1));
    pushState({ phase: "starting" });
    expect(batches).toEqual([[msg(1)]]);
    expect(old.closed).toBe(true);
    frames[0]?.();
    old.emit(msg(2));
    conn.send({ type: "turn/cancel", turnId: "t" });
    expect(old.sent).toEqual([]);
    const next = new FakePort();
    readyWith(next);
    expect(next.sent).toEqual([]);
    conn.send({ type: "turn/cancel", turnId: "t" });
    expect(next.sent).toEqual([{ type: "turn/cancel", turnId: "t" }]);
    expect(batches).toEqual([[msg(1)]]);
  });

  it("状态先到「就绪」、端口后到：这中间发的话先存着，新端口一到按顺序交出去", () => {
    const { win, conn, pushState, readyWith } = setup();
    const old = new FakePort();
    readyWith(old);
    pushState({ phase: "starting" });
    pushState({ phase: "ready", host: { state: "none" } });
    conn.send({ type: "turn/start", turnId: "t1", input: "a" });
    conn.send({ type: "turn/cancel", turnId: "t1" });
    expect(old.sent).toEqual([]);
    const next = new FakePort();
    win.post({ ports: [next] });
    expect(next.sent).toEqual([
      { type: "turn/start", turnId: "t1", input: "a" },
      { type: "turn/cancel", turnId: "t1" },
    ]);
    conn.send({ type: "turn/cancel", turnId: "t2" });
    expect(next.sent).toHaveLength(3);
  });

  it("被换掉的进程的端口迟到：关掉不用，存着的话等当前进程的端口", () => {
    const { win, conn, pushState } = setup();
    pushState({ phase: "ready", host: { state: "none" } });
    pushState({ phase: "starting" });
    pushState({ phase: "ready", host: { state: "none" } });
    conn.send({ type: "turn/start", turnId: "t1", input: "a" });
    const stale = new FakePort();
    win.post({ ports: [stale] });
    expect(stale.closed).toBe(true);
    expect(stale.sent).toEqual([]);
    expect(stale.onmessage).toBeNull();
    const current = new FakePort();
    win.post({ ports: [current] });
    expect(current.sent).toEqual([{ type: "turn/start", turnId: "t1", input: "a" }]);
  });

  it("没等到端口 Worker 又换了：存着的话属于旧的那个，丢掉，不发给下一个", () => {
    const { win, conn, pushState, readyWith } = setup();
    pushState({ phase: "ready", host: { state: "none" } });
    conn.send({ type: "turn/start", turnId: "t1", input: "a" });
    pushState({ phase: "crashed", reason: "x" });
    const stale = new FakePort();
    win.post({ ports: [stale] });
    expect(stale.closed).toBe(true);
    pushState({ phase: "starting" });
    const next = new FakePort();
    readyWith(next);
    expect(next.sent).toEqual([]);
  });

  it("dispose 退订、关端口，不再交消息", () => {
    const { win, calls, frames, batches, conn, readyWith } = setup();
    const port = new FakePort();
    readyWith(port);
    port.emit(msg(1));
    conn.dispose();
    frames[0]?.();
    expect(batches).toEqual([]);
    expect(port.closed).toBe(true);
    expect(calls.unsub).toBe(1);
    expect(win.listeners.size).toBe(0);
  });
});
