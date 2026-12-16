// Agent Worker 入口：跑在 utilityProcess 里，承载 agent-runtime。崩了只死这一个进程，窗口和主进程不受影响。
// 密钥只在这个进程的环境里（运行时按 $ANTHROPIC_API_KEY 等展开），从不发给渲染进程。
import {
  JsonlSessionStore,
  LeadEngineerAgent,
  OfficialSdkTransport,
  PolicyEngine,
  parseModelSpec,
} from "@nexteda/agent-runtime";
import {
  type ServerMessage,
  WORKER_CONFIG_ENV,
  type WorkerConfig,
  type WorkerReport,
} from "../shared/agent-protocol";
import { AgentSession, secretRedactor, transcriptOf } from "./agent-session";

/** 跨天会话的 id：一个项目目录一份对话 */
const SESSION_ID = "desktop";

const parentPort = process.parentPort;
const report = (message: WorkerReport) => parentPort.postMessage(message);

function createSession(config: WorkerConfig, send: (message: ServerMessage) => void): AgentSession {
  const spec = parseModelSpec(config.model);
  if (!spec)
    throw new Error(`模型写法不对：「${config.model}」，应为 provider/model 或 provider/model#effort`);
  const sessionStore =
    config.projectDir && !config.readonly ? new JsonlSessionStore(config.projectDir, SESSION_ID) : undefined;
  const session = new AgentSession(
    (onEvent) => {
      const agent = new LeadEngineerAgent({
        projectRoot: config.projectDir ?? "",
        target: {
          provider: spec.provider,
          model: spec.model,
          effort: spec.effort ?? "medium",
          ...(config.baseUrl ? { baseUrl: config.baseUrl } : {}),
        },
        transport: new OfficialSdkTransport(),
        policy: new PolicyEngine({ untrustedReadonlyMode: config.readonly }),
        sessionStore,
        streaming: true,
        onEvent,
      });
      agent.loadSession();
      return {
        runTurn: (text, images, options) => agent.runTurn(text, images, options),
        transcript: () => transcriptOf(agent.getHistory()),
      };
    },
    send,
    secretRedactor(process.env),
  );
  return session;
}

function main(): void {
  const config = JSON.parse(process.env[WORKER_CONFIG_ENV] ?? "null") as WorkerConfig | null;
  if (!config) throw new Error("缺少 Worker 配置");
  const ports = new Set<Electron.MessagePortMain>();
  const send = (message: ServerMessage) => {
    for (const port of ports) port.postMessage(message);
  };
  const session = createSession(config, send);

  parentPort.on("message", (event) => {
    if ((event.data as { type?: unknown } | null)?.type !== "client") return;
    const port = event.ports[0];
    if (!port) return;
    ports.add(port);
    port.on("message", (e) => session.handle(e.data));
    port.on("close", () => ports.delete(port));
    port.start();
    port.postMessage(session.hello());
  });
  report({ type: "ready" });
}

try {
  main();
} catch (err) {
  report({ type: "fatal", message: err instanceof Error ? err.message : String(err) });
}
