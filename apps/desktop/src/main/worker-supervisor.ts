// 看管 Agent Worker（utilityProcess）：启动、等它就绪、发现崩溃、重启，并给每个窗口接一条直通 Worker 的 MessagePort。
// 不碰 electron：fork 和建通道由外面传入，所以能用假进程测崩溃、超时、重启的各种时序。
import type { EventEmitter } from "node:events";
import type { HostStatus, ProjectFileKind, WorkerReport, WorkerState } from "../shared/agent-protocol";

export interface WorkerProcess extends EventEmitter {
  postMessage(message: unknown, transfer?: object[]): void;
  /** 对应 utilityProcess 的 `kill()`；`exit` 事件之后才算真的走了 */
  kill(): boolean;
}

/** 一个窗口：接收状态，接收端口 */
export interface AgentClient {
  id: number;
  sendState(state: WorkerState): void;
  /** 把端口交给页面；窗口已销毁时抛错，监督者就丢掉这个客户端 */
  deliverPort(port: object): void;
}

export interface SupervisorDeps {
  fork(): WorkerProcess;
  newChannel(): { port1: object; port2: object };
  /** 超过这么久还没报 ready，就当 Worker 起不来 */
  readyTimeoutMs: number;
}

const isReport = (value: unknown): value is WorkerReport =>
  typeof value === "object" && value !== null && "type" in value;

export class WorkerSupervisor {
  private proc: WorkerProcess | null = null;
  private state: WorkerState = { phase: "starting" };
  private readyTimer: ReturnType<typeof setTimeout> | undefined;
  /** 这个 Worker 报上来的工程文件类型；换 Worker 就不算了 */
  private kinds: readonly ProjectFileKind[] = [];
  private readonly clients = new Map<number, AgentClient>();

  constructor(private readonly deps: SupervisorDeps) {}

  getState(): WorkerState {
    return this.state;
  }

  projectFileKinds(): readonly ProjectFileKind[] {
    return this.kinds;
  }

  start(): void {
    if (this.proc) return;
    this.kinds = [];
    this.setState({ phase: "starting" });
    let proc: WorkerProcess;
    try {
      proc = this.deps.fork();
    } catch (err) {
      this.setState({ phase: "crashed", reason: `助手进程没能启动：${describe(err)}` });
      return;
    }
    this.proc = proc;
    // 下面的回调都先核对 this.proc === proc：重启换掉的旧进程，迟到的事件不能改新进程的状态
    proc.on("message", (message: unknown) => {
      if (this.proc !== proc || !isReport(message)) return;
      if (message.type === "ready") this.becomeReady(message.host);
      else if (message.type === "projectFiles") this.kinds = message.kinds;
      else if (message.type === "fatal") this.fail(proc, message.message);
    });
    // fail 自己会核对 proc 还是不是当前的，重启后旧进程迟到的 exit 到这里什么都不改
    proc.on("exit", (code: number) => this.fail(proc, `助手进程意外退出（退出码 ${code}）`));
    this.readyTimer = setTimeout(
      () => this.fail(proc, `助手进程 ${this.deps.readyTimeoutMs / 1000} 秒内没有就绪`),
      this.deps.readyTimeoutMs,
    );
  }

  /** 换一个新进程；旧进程（若还在）被杀，它的退出事件按实例比对后忽略 */
  restart(): void {
    this.release()?.kill();
    this.start();
  }

  /** 给 Worker 发一条只有主进程能发的指令；Worker 没在跑返回 false */
  control(message: unknown): boolean {
    if (!this.proc || this.state.phase !== "ready") return false;
    this.proc.postMessage(message);
    return true;
  }

  /** 应用退出时用，不再改状态、不通知窗口 */
  stop(): void {
    this.release()?.kill();
  }

  /** 窗口准备好收端口：先给当前状态，Worker 已就绪就接一条端口；没就绪等 ready 时统一接 */
  connect(client: AgentClient): void {
    this.clients.set(client.id, client);
    this.notify(client, () => client.sendState(this.state));
    if (this.state.phase === "ready") this.attach(client);
  }

  disconnect(id: number): void {
    this.clients.delete(id);
  }

  private becomeReady(host: HostStatus): void {
    clearTimeout(this.readyTimer);
    this.setState({ phase: "ready", host });
    for (const client of [...this.clients.values()]) this.attach(client);
  }

  private fail(proc: WorkerProcess, reason: string): void {
    if (this.proc !== proc) return;
    this.release()?.kill();
    this.setState({ phase: "crashed", reason });
  }

  private release(): WorkerProcess | null {
    clearTimeout(this.readyTimer);
    const proc = this.proc;
    this.proc = null;
    return proc;
  }

  private attach(client: AgentClient): void {
    if (!this.proc) return;
    const { port1, port2 } = this.deps.newChannel();
    this.proc.postMessage({ type: "client" }, [port1]);
    this.notify(client, () => client.deliverPort(port2));
  }

  private setState(state: WorkerState): void {
    this.state = state;
    for (const client of [...this.clients.values()]) this.notify(client, () => client.sendState(state));
  }

  /** 窗口销毁后发消息会抛错：丢掉这个客户端，不让它影响别的窗口 */
  private notify(client: AgentClient, send: () => void): void {
    try {
      send();
    } catch {
      this.clients.delete(client.id);
    }
  }
}

const describe = (err: unknown) => (err instanceof Error ? err.message : String(err));
