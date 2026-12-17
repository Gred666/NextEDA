// 渲染进程这一头的 Agent 连接：收预加载转进来的 MessagePort，把端口上的消息按帧合并后交出去。
// 流式输出每秒可能几百条，逐条 setState 会让 React 每帧重渲多次；这里只往队列里追加，每帧交一批。
// 端口跟着 Worker 进程走：状态一离开「就绪」，旧端口就作废。状态走 IPC，端口多绕一道 window.postMessage，
// 所以「就绪」常比新端口先到，这中间发的话先存着，新端口一到再交。
// 监督者每给这个窗口发一次「就绪」，紧跟着交一个端口（worker-supervisor.ts 的 connect / becomeReady），
// 所以第 n 个端口属于第 n 次「就绪」；数对不上的是已被换掉的进程迟到的端口，关掉不用。
import {
  AGENT_PORT_WINDOW_MESSAGE,
  type ClientMessage,
  type ServerMessage,
  type WorkerState,
} from "../../shared/agent-protocol";
import type { AgentBridge } from "../../shared/bridge";

/** 页面和端口里用到的那一小部分接口，测试可以替身 */
export interface PortLike {
  postMessage(message: unknown): void;
  close(): void;
  onmessage: ((event: { data: unknown }) => void) | null;
}
export interface WindowLike {
  addEventListener(type: "message", listener: (event: PortEvent) => void): void;
  removeEventListener(type: "message", listener: (event: PortEvent) => void): void;
}
export interface PortEvent {
  source: unknown;
  data: unknown;
  ports: readonly PortLike[];
}

export interface AgentConnection {
  send(message: ClientMessage): void;
  dispose(): void;
}

export function connectAgent(
  bridge: AgentBridge,
  win: WindowLike & object,
  handlers: { onState(state: WorkerState): void; onMessages(batch: ServerMessage[]): void },
  schedule: (flush: () => void) => void = (flush) => requestAnimationFrame(flush),
): AgentConnection {
  let port: PortLike | null = null;
  let queue: ServerMessage[] = [];
  /** 「就绪」已到、新端口还没到时发的话 */
  let outbox: ClientMessage[] = [];
  let scheduled = false;
  let disposed = false;
  let ready = false;
  let readyCount = 0;
  let portCount = 0;

  const flush = () => {
    scheduled = false;
    if (disposed || queue.length === 0) return;
    const batch = queue;
    queue = [];
    handlers.onMessages(batch);
  };

  const onWindowMessage = (event: PortEvent) => {
    // 只认预加载转来的：来源是本页面自己、带约定的消息名（Electron MessagePort 教程）
    if (
      event.source !== win ||
      (event.data as { channel?: unknown } | null)?.channel !== AGENT_PORT_WINDOW_MESSAGE
    ) {
      return;
    }
    const next = event.ports[0];
    if (!next) return;
    portCount += 1;
    if (!ready || portCount !== readyCount) {
      next.close();
      return;
    }
    // Worker 重启后会送来新端口；旧端口的尾巴先交出去，再换
    flush();
    port?.close();
    port = next;
    next.onmessage = (e) => {
      if (port !== next) return;
      queue.push(e.data as ServerMessage);
      if (!scheduled) {
        scheduled = true;
        schedule(flush);
      }
    };
    const pending = outbox;
    outbox = [];
    for (const message of pending) next.postMessage(message);
  };

  const onState = (state: WorkerState) => {
    ready = state.phase === "ready";
    if (ready) readyCount += 1;
    else {
      // 旧进程被换掉或退出了：它的端口作废，发过去的话没人收；还没发出去的也是给它的，一并丢掉
      flush();
      port?.close();
      port = null;
      outbox = [];
    }
    handlers.onState(state);
  };

  win.addEventListener("message", onWindowMessage);
  const unsubscribe = bridge.onState(onState);
  bridge.connect();

  return {
    send: (message) => {
      if (port) port.postMessage(message);
      // 不在「就绪」时没有进程收：丢掉，界面那头已按 Worker 状态把这一轮标成失败
      else if (ready) outbox.push(message);
    },
    dispose() {
      disposed = true;
      win.removeEventListener("message", onWindowMessage);
      unsubscribe();
      port?.close();
      port = null;
    },
  };
}
