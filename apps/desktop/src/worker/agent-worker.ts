// Agent Worker 入口：跑在 utilityProcess 里，承载 agent-runtime。崩了只死这一个进程，窗口和主进程不受影响。
// 密钥只在这个进程的环境里（运行时按 $ANTHROPIC_API_KEY 等展开），从不发给渲染进程。
import {
  buildPackCatalog,
  cacheHitRate,
  type DecisionCardRequest,
  hostEnv,
  JsonlSessionStore,
  LeadEngineerAgent,
  ModelRouter,
  OfficialSdkTransport,
  PolicyEngine,
  parseModelSpec,
  readTurns,
  StdioMcpClient,
  type StdioMcpClientOptions,
  toolTitle,
} from "@nexteda/agent-runtime";
import {
  type HostStatus,
  type ServerMessage,
  WORKER_CONFIG_ENV,
  type WorkerConfig,
  type WorkerReport,
} from "../shared/agent-protocol";
import { explainProblem } from "../shared/problem";
import { KEY_ENV } from "../shared/settings";
import { AgentSession, secretRedactor, sessionUsage } from "./agent-session";
import { authorizePlugin } from "./authorize";
import { BoardFeed, type BoardMessage, boardOptions } from "./board";
import { askedBy, type CardParts, diffOf } from "./diff-card";
import { exportBundle } from "./export-bundle";
import { explainModelError } from "./model-errors";
import { openRouterPrices, reportModels } from "./model-list";
import { PartsFeed } from "./parts";
import { PluginPages } from "./plugin-pages";
import { PluginShop } from "./plugin-shop";
import { customWindowProbe, providerRegistry } from "./registry";
import { loadRoles, readonlyCacheDir, userDataDir } from "./roles";
import { leadTarget } from "./target";
import { Workflows } from "./workflows";

/** 跨天会话的 id：一个项目目录一份对话 */
const SESSION_ID = "desktop";

const parentPort = process.parentPort;
const report = (message: WorkerReport) => parentPort.postMessage(message);

/** 宿主起不来或不回应不能拖住整个 Worker：超过这个时间算连接失败，聊天照常，只是没有宿主工具 */
const HOST_CONNECT_TIMEOUT_MS = 10_000;

/**
 * 连工程宿主（nexteda-host，标准 MCP stdio）。宿主自己经 elicitation 问人的确认，交给 `confirm`（决策卡）。
 * 项目没有信任时宿主以只读模式启动。连不上返回失败原因，不抛错。
 */
async function connectHost(
  on: Required<Pick<StdioMcpClientOptions, "onResourceUpdated" | "onToolsChanged">>,
  config: WorkerConfig,
  confirm: (
    request: { tool?: string; message: string; card?: unknown },
    context: { signal: AbortSignal },
  ) => Promise<boolean>,
): Promise<{ host: StdioMcpClient; status: HostStatus } | { host: undefined; status: HostStatus }> {
  if (!config.host || !config.projectDir) return { host: undefined, status: { state: "none" } };
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const command = StdioMcpClient.buildHostCommand({
      hostBinary: config.host.bin,
      projectDir: config.projectDir,
      ...(config.host.pluginsDir ? { pluginsDir: config.host.pluginsDir } : {}),
      ...(config.host.dataDir ? { dataDir: config.host.dataDir } : {}),
      readonly: config.readonly,
    });
    // 宿主等人回答的时间（默认 10 分钟）；测试里调短
    if (config.host.reviewTimeoutSecs)
      command.args.push("--review-timeout-secs", String(config.host.reviewTimeoutSecs));
    const connecting = StdioMcpClient.connect(command, undefined, {
      onConfirmationRequest: confirm,
      ...on,
    });
    const host = await Promise.race([
      connecting,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          // 迟到的连接要关掉，不然宿主子进程留着
          connecting.then(
            (late) => late.close(),
            () => {},
          );
          reject(new Error(`${HOST_CONNECT_TIMEOUT_MS / 1000} 秒内没有连上`));
        }, HOST_CONNECT_TIMEOUT_MS);
      }),
    ]);
    return { host, status: { state: "connected", tools: (await host.listTools()).length } };
  } catch (err) {
    return {
      host: undefined,
      status: { state: "failed", message: err instanceof Error ? err.message : String(err) },
    };
  } finally {
    clearTimeout(timer);
  }
}

async function createSession(
  config: WorkerConfig,
  send: (message: ServerMessage) => void,
): Promise<{
  session: AgentSession;
  hostStatus: HostStatus;
  board: BoardFeed | undefined;
  parts: PartsFeed;
  pages: PluginPages | undefined;
  shop: PluginShop | undefined;
  workflows: Workflows;
  roles: ServerMessage;
  exportTo: (outputPath: string) => void;
  latestModels: () => ServerMessage | undefined;
}> {
  const spec = parseModelSpec(config.model);
  if (!spec)
    throw new Error(`模型写法不对：「${config.model}」，应为 provider/model 或 provider/model#effort`);
  const reviewer = config.reviewer ? parseModelSpec(config.reviewer) : undefined;
  if (config.reviewer && !reviewer) throw new Error(`复核模型写法不对：「${config.reviewer}」`);
  const registry = providerRegistry(config);
  const probeWindows = customWindowProbe(
    registry,
    config,
    [spec, reviewer].filter((s) => s?.provider === "custom").map((s) => s?.model ?? ""),
  );
  void probeWindows();
  const transport = new OfficialSdkTransport({ registry });
  const router = new ModelRouter({
    registry,
    transport,
    routing: { default: spec, ...(reviewer ? { overrides: { reviewer } } : {}) },
  });
  // 决策卡：运行时的副作用审批和宿主的确认都经这个会话发给用户
  let session: AgentSession | undefined;
  let board: BoardFeed | undefined;
  let pages: PluginPages | undefined;
  // 物料页的数据从工具调用里读
  const parts = new PartsFeed(send);
  const ask = (request: DecisionCardRequest, options?: { signal?: AbortSignal }) => {
    if (!session) throw new Error("会话还没准备好");
    const { attachment, ...card } = request;
    return session.requestDecision({ ...card, ...(attachment as CardParts | undefined) }, options);
  };
  const policy = new PolicyEngine({ untrustedReadonlyMode: config.readonly, approvalHandler: ask });
  const { host: rawHost, status: hostStatus } = await connectHost(
    {
      onResourceUpdated: () => board?.notifyUpdated(),
      // 装、停、卸了插件，或授权变了（不管是在哪里点的）：项目菜单、指引和插件的页面跟着更新
      onToolsChanged: () => {
        pages?.reload();
        board?.reloadPlugins();
      },
    },
    config,
    async (r, context) => {
      // 宿主连上之后才会问；运行时把它当不透明的 attachment 带过来
      const diff = await diffOf(r.card, rawHost);
      const asks = askedBy(r.card);
      const attachment: CardParts = { ...(diff ? { diff } : {}), ...(asks ? { asks } : {}) };
      return policy.confirmHostRequest({ ...r, attachment }, context);
    },
  );
  // 插件的页面：助手做出来的文件，哪个页面画得了就交给它
  pages = rawHost ? new PluginPages(rawHost, send) : undefined;
  // 助手的调用经过这两层；看板等别的用途仍用原来的连接
  const host = rawHost && pages ? parts.wrap(pages.wrap(rawHost)) : undefined;
  // 插件页：另起一个管理服务，助手碰不到它。没有项目也能用
  const manager = config.host;
  const shop =
    manager &&
    new PluginShop(
      (confirm) =>
        StdioMcpClient.connect(
          {
            command: manager.bin,
            args: ["plugin-manager", ...(manager.pluginsDir ? ["--plugins", manager.pluginsDir] : [])],
            env: hostEnv(manager.dataDir),
          },
          undefined,
          { onConfirmationRequest: confirm },
        ),
      (state) => send({ type: "shop", state }),
    );
  // 项目要连宿主却没连上：宿主管的球权和写保护都没了，退回只读，不放开本机命令
  if (config.host && config.projectDir && !host) policy.setUntrustedReadonly(true);
  const hostTools = host ? await host.listTools() : undefined;
  const titles = new Map(hostTools?.map((t) => [t.name, toolTitle(t)]));
  // 宿主打开项目时补好了角色文件的保护，之后才读
  const roles = loadRoles({
    env: process.env,
    ...(config.projectDir ? { projectDir: config.projectDir } : {}),
    trusted: !policy.isUntrustedReadonly(),
    registry,
    router,
    ...(hostTools ? { hostTools: hostTools.map((t) => t.name) } : {}),
  });
  // 宿主里装了技能包：把目录放进系统提示词的静态前缀，主程按目录用 pack_read 现读正文（#254）。
  // 一个会话取一次，内容不变字节就不变，不破坏提示缓存
  const packCatalog = host ? await buildPackCatalog(host) : "";
  const sessionStore =
    config.projectDir && !policy.isUntrustedReadonly()
      ? new JsonlSessionStore(config.projectDir, SESSION_ID)
      : undefined;
  const cacheDir = config.projectDir && readonlyCacheDir(process.env, config.projectDir);
  const redact = secretRedactor(process.env);
  const dataDir = userDataDir(process.env);
  // 主程和流程里的每一步用同一套：模型、权限、命令护栏、宿主
  const shared = {
    ...(config.host
      ? {
          commandGuard: {
            hostBin: config.host.bin,
            privateDirs: config.host.privateDirs ?? [],
            readOnlyDirs: config.host.readOnlyDirs ?? [],
            // 主进程里也有解密后的模型密钥
            protectPids: [process.ppid],
            hiddenEnv: Object.values(KEY_ENV),
          },
        }
      : {}),
    target: leadTarget(config, spec),
    transport,
    router,
    policy,
    profiles: roles.profiles,
    ...(host ? { host } : {}),
  };
  const workflows = new Workflows({
    run: {
      ...shared,
      registry,
      listing: openRouterPrices(registry, process.env),
      ...(config.projectDir ? { projectRoot: config.projectDir } : {}),
      ...(dataDir ? { userDataDir: dataDir } : {}),
      ...(cacheDir ? { readonlyCacheDir: cacheDir } : {}),
    },
    send: (state) => send({ type: "workflows", state }),
    chatting: () => session?.chatting ?? false,
    closeCards: (reason) => session?.closeDecisions(reason),
    explain: (err, target) => {
      // 不带模型的是流程自己的错，不往厂商身上猜
      if (!target) return explainProblem(err instanceof Error ? err.message : String(err));
      const on = parseModelSpec(target) ?? spec;
      const { message, detail } = explainModelError(err, on.provider, on.model);
      return { text: message.replace(/^这一轮没有做完。/, ""), ...(detail ? { detail } : {}) };
    },
    redact,
  });
  session = new AgentSession(
    (onEvent) => {
      const agent = new LeadEngineerAgent({
        projectRoot: config.projectDir ?? "",
        ...shared,
        ...(packCatalog ? { skillsMarkdown: packCatalog } : {}),
        sessionStore,
        ...(cacheDir ? { toolOutput: { readonlyCacheDir: cacheDir } } : {}),
        streaming: true,
        onEvent,
      });
      agent.loadSession();
      return {
        runTurn: async (text, images, options) => {
          try {
            return await agent.runTurn(text, images, options);
          } finally {
            // 本机 Ollama 的模型这时才加载，能读到它真实的窗口
            void probeWindows();
          }
        },
        transcript: () => agent.getTranscript(),
        titleOf: (tool) => titles.get(tool),
        lastTurn: () => (sessionStore ? readTurns(config.projectDir ?? "", SESSION_ID)[0] : undefined),
        stats: () => {
          const total = agent.getTotalUsage();
          const used = total.inputTokens + total.outputTokens > 0;
          return {
            ...(used ? { usage: sessionUsage(total, cacheHitRate(total)) } : {}),
            context: agent.getContext(),
          };
        },
      };
    },
    send,
    redact,
    (err) => explainModelError(err, spec.provider, spec.model),
    {
      authorizePlugin: (pluginId) => {
        if (!host) return;
        void authorizePlugin(host, pluginId).then((message) => {
          if (message) send({ type: "plugin/authorize-failed", message });
        });
      },
      openPage: (uri) => void pages?.open(uri),
      callFromPage: (call) => void pages?.call(call),
      shop: (action) => void shop?.act(action),
      answerShop: (id, approved) => shop?.answer(id, approved),
      workflow: (action) => void workflows.act(action),
      busy: () => workflows.busy(),
    },
  );
  // 看板：宿主连上了才有数据；不等第一份取完，免得拖慢就绪
  if (rawHost) {
    const show = (message: BoardMessage) => {
      send({ type: "board", ...message });
      void parts.recheck();
      const plugins = message.snapshot?.plugins;
      if (plugins) report({ type: "projectFiles", kinds: plugins.flatMap((p) => p.projectFiles ?? []) });
    };
    board = new BoardFeed(rawHost, show, boardOptions(config));
    void board.start();
  }
  const exportTo = (outputPath: string) => {
    if (!host)
      return send({ type: "export", status: { state: "failed", path: outputPath, message: "没有连上项目" } });
    void exportBundle(host, outputPath, (status) => send({ type: "export", status }));
  };
  // 模型清单后台取，不拖慢就绪；取到了发给在的窗口，后开的窗口在连上时补发
  let models: ServerMessage | undefined;
  void reportModels(
    config,
    { registry, env: process.env, current: { lead: spec, ...(reviewer ? { reviewer } : {}) } },
    redact,
  ).then((report) => {
    models = { type: "models", ...report };
    send(models);
  });
  return {
    session,
    hostStatus,
    board,
    parts,
    pages,
    shop,
    workflows,
    roles: { type: "roles", ...roles.report },
    exportTo,
    latestModels: () => models,
  };
}

async function main(): Promise<void> {
  const config = JSON.parse(process.env[WORKER_CONFIG_ENV] ?? "null") as WorkerConfig | null;
  if (!config) throw new Error("缺少 Worker 配置");
  const ports = new Set<Electron.MessagePortMain>();
  const send = (message: ServerMessage) => {
    for (const port of ports) port.postMessage(message);
  };
  const { session, hostStatus, board, parts, pages, shop, workflows, roles, exportTo, latestModels } =
    await createSession(config, send);

  parentPort.on("message", (event) => {
    const data = event.data as { type?: unknown; outputPath?: unknown } | null;
    // 主进程的指令（只有主进程能发）：导出路径是用户在系统保存对话框里选的
    if (data?.type === "export-bundle") {
      if (typeof data.outputPath === "string" && data.outputPath !== "") exportTo(data.outputPath);
      return;
    }
    if (data?.type !== "client") return;
    const port = event.ports[0];
    if (!port) return;
    ports.add(port);
    port.on("message", (e) => session.handle(e.data));
    port.on("close", () => {
      ports.delete(port);
      board?.setActive(ports.size > 0);
    });
    port.start();
    port.postMessage(session.hello());
    port.postMessage(roles);
    for (const pending of session.pendingDecisions()) port.postMessage(pending);
    const latest = board?.latest();
    if (latest) port.postMessage({ type: "board", ...latest });
    const known = parts.latest();
    if (known) port.postMessage(known);
    void pages?.latest().then((shown) => {
      for (const message of shown) port.postMessage(message);
    });
    const inShop = shop?.latest();
    if (inShop) port.postMessage({ type: "shop", state: inShop });
    const flows = workflows.latest();
    if (flows) port.postMessage({ type: "workflows", state: flows });
    const listed = latestModels();
    if (listed) port.postMessage(listed);
    board?.setActive(true);
  });
  report({ type: "ready", host: hostStatus });
}

main().catch((err: unknown) => {
  report({ type: "fatal", message: err instanceof Error ? err.message : String(err) });
});
