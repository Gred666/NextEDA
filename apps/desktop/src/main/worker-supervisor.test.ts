import { EventEmitter } from "node:events";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { WorkerState } from "../shared/agent-protocol";
import { type AgentClient, type WorkerProcess, WorkerSupervisor } from "./worker-supervisor";

class FakeProcess extends EventEmitter implements WorkerProcess {
  posted: { message: unknown; transfer?: object[] }[] = [];
  killed = false;
  postMessage(message: unknown, transfer?: object[]): void {
    this.posted.push({ message, transfer });
  }
  kill(): boolean {
    this.killed = true;
    return true;
  }
}

function setup(readyTimeoutMs = 1000) {
  const procs: FakeProcess[] = [];
  const supervisor = new WorkerSupervisor({
    fork: () => {
      const proc = new FakeProcess();
      procs.push(proc);
      return proc;
    },
    newChannel: () => ({ port1: { p: 1 }, port2: { p: 2 } }),
    readyTimeoutMs,
  });
  const states: WorkerState[] = [];
  const ports: object[] = [];
  const client: AgentClient = {
    id: 1,
    sendState: (s) => states.push(s),
    deliverPort: (p) => ports.push(p),
  };
  return { supervisor, procs, states, ports, client };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("WorkerSupervisor", () => {
  it("收到 ready 才算就绪，并给已连接的窗口接端口", () => {
    const { supervisor, procs, states, ports, client } = setup();
    supervisor.start();
    supervisor.connect(client);
    expect(states).toEqual([{ phase: "starting" }]);
    expect(ports).toHaveLength(0);

    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    expect(supervisor.getState()).toEqual({ phase: "ready", host: { state: "none" } });
    expect(ports).toEqual([{ p: 2 }]);
    expect(procs[0]?.posted).toEqual([{ message: { type: "client" }, transfer: [{ p: 1 }] }]);
  });

  it("就绪时带上宿主连接状态，窗口收到", () => {
    const { supervisor, procs, states, client } = setup();
    supervisor.start();
    supervisor.connect(client);
    procs[0]?.emit("message", { type: "ready", host: { state: "connected", tools: 17 } });
    expect(supervisor.getState()).toEqual({ phase: "ready", host: { state: "connected", tools: 17 } });
    expect(states.at(-1)).toEqual({ phase: "ready", host: { state: "connected", tools: 17 } });
  });

  it("工程文件类型听在跑的 Worker 的；换了 Worker 就不算了，旧进程迟到的也不听", () => {
    const { supervisor, procs } = setup();
    const kinds = [{ extension: "eprj3", openWith: "甲" }];
    supervisor.start();
    expect(supervisor.projectFileKinds()).toEqual([]);
    procs[0]?.emit("message", { type: "projectFiles", kinds });
    expect(supervisor.projectFileKinds()).toEqual(kinds);
    supervisor.restart();
    procs[0]?.emit("message", { type: "projectFiles", kinds });
    expect(supervisor.projectFileKinds()).toEqual([]);
  });

  it("已就绪后才连上的窗口立刻拿到端口", () => {
    const { supervisor, procs, ports, client } = setup();
    supervisor.start();
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    supervisor.connect(client);
    expect(ports).toHaveLength(1);
  });

  it("进程意外退出：状态变崩溃并带退出码，不抛错", () => {
    const { supervisor, procs, states, client } = setup();
    supervisor.start();
    supervisor.connect(client);
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    procs[0]?.emit("exit", 139);
    expect(supervisor.getState()).toEqual({ phase: "crashed", reason: "助手进程意外退出（退出码 139）" });
    expect(states.at(-1)).toEqual(supervisor.getState());
  });

  it("重启后旧进程迟到的 exit 不改新进程的状态", () => {
    const { supervisor, procs } = setup();
    supervisor.start();
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    supervisor.restart();
    expect(procs[0]?.killed).toBe(true);
    expect(procs).toHaveLength(2);
    procs[0]?.emit("exit", 1);
    procs[0]?.emit("message", { type: "fatal", message: "旧的" });
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    expect(supervisor.getState()).toEqual({ phase: "starting" });
    procs[1]?.emit("message", { type: "ready", host: { state: "none" } });
    expect(supervisor.getState()).toEqual({ phase: "ready", host: { state: "none" } });
  });

  it("崩溃后 restart 回到启动中，再 ready 给窗口新端口", () => {
    const { supervisor, procs, ports, client } = setup();
    supervisor.start();
    supervisor.connect(client);
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    procs[0]?.emit("exit", 1);
    supervisor.restart();
    expect(supervisor.getState()).toEqual({ phase: "starting" });
    procs[1]?.emit("message", { type: "ready", host: { state: "none" } });
    expect(ports).toHaveLength(2);
  });

  it("超时没 ready：杀掉并报崩溃", () => {
    const { supervisor, procs } = setup(5000);
    supervisor.start();
    vi.advanceTimersByTime(4999);
    expect(supervisor.getState()).toEqual({ phase: "starting" });
    vi.advanceTimersByTime(1);
    expect(procs[0]?.killed).toBe(true);
    expect(supervisor.getState()).toEqual({ phase: "crashed", reason: "助手进程 5 秒内没有就绪" });
  });

  it("ready 之后不再触发超时", () => {
    const { supervisor, procs } = setup(5000);
    supervisor.start();
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    vi.advanceTimersByTime(60_000);
    expect(supervisor.getState()).toEqual({ phase: "ready", host: { state: "none" } });
  });

  it("Worker 报 fatal：带原因崩溃并杀掉进程", () => {
    const { supervisor, procs } = setup();
    supervisor.start();
    procs[0]?.emit("message", { type: "fatal", message: "模型写法不对" });
    expect(procs[0]?.killed).toBe(true);
    expect(supervisor.getState()).toEqual({ phase: "crashed", reason: "模型写法不对" });
  });

  it("fork 抛错也只是崩溃状态", () => {
    const supervisor = new WorkerSupervisor({
      fork: () => {
        throw new Error("找不到入口");
      },
      newChannel: () => ({ port1: {}, port2: {} }),
      readyTimeoutMs: 1000,
    });
    supervisor.start();
    expect(supervisor.getState()).toEqual({ phase: "crashed", reason: "助手进程没能启动：找不到入口" });
  });

  it("窗口销毁后发消息抛错：丢掉它，不影响别的窗口", () => {
    const { supervisor, procs, ports, client } = setup();
    let deadCalls = 0;
    const dead: AgentClient = {
      id: 2,
      sendState: () => {
        deadCalls++;
        throw new Error("Object has been destroyed");
      },
      deliverPort: () => {
        throw new Error("Object has been destroyed");
      },
    };
    supervisor.start();
    supervisor.connect(dead);
    supervisor.connect(client);
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    procs[0]?.emit("exit", 1);
    expect(ports).toHaveLength(1);
    expect(supervisor.getState().phase).toBe("crashed");
    expect(deadCalls).toBe(1);
  });

  it("stop 杀进程且之后的 exit 不再通知窗口", () => {
    const { supervisor, procs, states, client } = setup();
    supervisor.start();
    supervisor.connect(client);
    procs[0]?.emit("message", { type: "ready", host: { state: "none" } });
    const before = states.length;
    supervisor.stop();
    procs[0]?.emit("exit", 0);
    expect(procs[0]?.killed).toBe(true);
    expect(states).toHaveLength(before);
  });
});
