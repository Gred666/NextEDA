// 渲染进程这一头的 Agent 连接：收预加载转进来的 MessagePort，把端口上的消息按帧合并后交出去。
// 流式输出每秒可能几百条，逐条 setState 会让 React 每帧重渲多次；这里只往队列里追加，每帧交一批。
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
  let scheduled = false;
  let disposed = false;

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
  };

  win.addEventListener("message", onWindowMessage);
  const unsubscribe = bridge.onState(handlers.onState);
  bridge.connect();

  return {
    send: (message) => port?.postMessage(message),
    dispose() {
      disposed = true;
      win.removeEventListener("message", onWindowMessage);
      unsubscribe();
      port?.close();
      port = null;
    },
  };
}
