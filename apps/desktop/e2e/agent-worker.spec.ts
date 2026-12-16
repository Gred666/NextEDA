import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";

// 这个 tsconfig 没有 dom 库：evaluate 里的页面全局一律经这个类型取（类型会被擦掉，只有函数体送进页面）
interface PagePort {
  postMessage(message: unknown): void;
  onmessage: ((event: { data: unknown }) => void) | null;
}
interface AgentLog {
  messages: unknown[];
  states: unknown[];
  port: PagePort | null;
  ports: number;
}
interface PageGlobal {
  __agent: AgentLog;
  addEventListener(
    type: "message",
    listener: (event: { source: unknown; data: { channel?: string } | null; ports: PagePort[] }) => void,
  ): void;
  nexteda: {
    appInfo(): Promise<{ architecture: string }>;
    agent: {
      connect(): void;
      restart(): Promise<void>;
      onState(listener: (state: unknown) => void): () => void;
    };
  };
}

const API_KEY = "sk-ant-e2e-secret-0123456789";
let gateway: Gateway;
let projectDir: string;

test.beforeEach(async () => {
  gateway = await startGateway();
  projectDir = mkdtempSync(join(tmpdir(), "nexteda-desktop-e2e-"));
});
test.afterEach(async () => {
  await gateway.close();
  rmSync(projectDir, { recursive: true, force: true });
});

async function launch(env: Record<string, string> = {}): Promise<{ app: ElectronApplication; page: Page }> {
  const app = await electron.launch({
    args: ["."],
    cwd: join(__dirname, ".."),
    env: {
      ...process.env,
      ANTHROPIC_API_KEY: API_KEY,
      NEXTEDA_BASE_URL: gateway.url,
      NEXTEDA_PROJECT_DIR: projectDir,
      ...env,
    },
  });
  const page = await app.firstWindow();
  return { app, page };
}

/** 像渲染层那样接端口：先挂 window 监听，再 connect()。收到的一切记在页面的 __agent 上 */
async function connect(page: Page): Promise<void> {
  await page.evaluate(() => {
    const w = globalThis as unknown as PageGlobal;
    const log: AgentLog = { messages: [], states: [], port: null, ports: 0 };
    w.__agent = log;
    w.addEventListener("message", (event) => {
      if (event.source !== w || event.data?.channel !== "nexteda:agent-port") return;
      const port = event.ports[0] ?? null;
      log.port = port;
      log.ports++;
      if (port) port.onmessage = (m) => log.messages.push(m.data);
    });
    w.nexteda.agent.onState((s) => log.states.push(s));
    w.nexteda.agent.connect();
  });
}

type Msg = {
  type: string;
  turnId?: string;
  outcome?: string;
  message?: string;
  event?: { kind: string; text?: string };
  transcript?: { role: string; text: string }[];
};
const log = (page: Page) =>
  page.evaluate(() => {
    const l = (globalThis as unknown as PageGlobal).__agent;
    return {
      messages: l.messages as Msg[],
      states: l.states as { phase: string; reason?: string }[],
      ports: l.ports,
    };
  });
const send = (page: Page, message: object) =>
  page.evaluate((m) => (globalThis as unknown as PageGlobal).__agent.port?.postMessage(m), message);
const appInfo = (page: Page) => page.evaluate(() => (globalThis as unknown as PageGlobal).nexteda.appInfo());
const restart = (page: Page) =>
  page.evaluate(() => (globalThis as unknown as PageGlobal).nexteda.agent.restart());
const lastState = async (page: Page) => (await log(page)).states.at(-1);
const replyText = (messages: Msg[], turnId: string) =>
  messages
    .filter((m) => m.type === "turn/event" && m.turnId === turnId && m.event?.kind === "text")
    .map((m) => m.event?.text)
    .join("");
const endOf = (messages: Msg[], turnId: string) =>
  messages.find((m) => m.type === "turn/end" && m.turnId === turnId);

test("Agent 跑在独立的 utility 进程，对话经 MessagePort 流式往返，密钥不到渲染层", async () => {
  const { app, page } = await launch();
  await connect(page);
  await expect.poll(async () => (await lastState(page))?.phase).toBe("ready");
  await expect.poll(async () => (await log(page)).messages.length).toBe(1);

  // 窗口入口不能顺手 require Worker 的包（共用模块没分出去时会这样），否则 Agent 又跑回主进程里
  const mainEntry = readFileSync(join(__dirname, "../out/main/index.js"), "utf8");
  expect(mainEntry).not.toMatch(/require\(["']\.\/agent-worker/);

  const metrics = await app.evaluate(({ app: a }) =>
    a.getAppMetrics().map((m) => ({ type: m.type, name: m.name })),
  );
  expect(metrics).toContainEqual({ type: "Utility", name: "NextEDA Agent Worker" });

  await send(page, { type: "turn/start", turnId: "t1", input: "你好" });
  await expect.poll(async () => endOf((await log(page)).messages, "t1")?.outcome).toBe("done");
  const { messages, states } = await log(page);
  expect(replyText(messages, "t1")).toBe("收到：你好。");
  expect(messages[0]).toEqual({ type: "hello", transcript: [] });

  expect(gateway.requests[0]?.apiKey).toBe(API_KEY);
  const everythingTheRendererSaw = JSON.stringify({
    messages,
    states,
    info: await appInfo(page),
  });
  expect(everythingTheRendererSaw).not.toContain(API_KEY);
  await app.close();
});

test("点停止：Worker 取消请求，网关侧连接被断开，回 aborted", async () => {
  const { app, page } = await launch();
  await connect(page);
  await expect.poll(async () => (await lastState(page))?.phase).toBe("ready");
  await send(page, { type: "turn/start", turnId: "slow", input: "慢慢说" });
  await expect.poll(async () => replyText((await log(page)).messages, "slow").length).toBeGreaterThan(2);
  await send(page, { type: "turn/cancel", turnId: "slow" });
  await expect.poll(async () => endOf((await log(page)).messages, "slow")?.outcome).toBe("aborted");
  await expect.poll(() => gateway.aborted()).toBe(1);
  // 取消后还能接着说下一轮
  await send(page, { type: "turn/start", turnId: "t2", input: "再来" });
  await expect.poll(async () => endOf((await log(page)).messages, "t2")?.outcome).toBe("done");
  await app.close();
});

test("杀掉 Worker：窗口不崩、状态变崩溃，重启后恢复此前的对话并带着历史继续", async () => {
  const { app, page } = await launch();
  await connect(page);
  await expect.poll(async () => (await lastState(page))?.phase).toBe("ready");
  await send(page, { type: "turn/start", turnId: "t1", input: "记住七" });
  await expect.poll(async () => endOf((await log(page)).messages, "t1")?.outcome).toBe("done");

  const pid = await app.evaluate(
    ({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid,
  );
  expect(pid).toBeGreaterThan(0);
  process.kill(pid as number);
  await expect.poll(async () => (await lastState(page))?.phase).toBe("crashed");
  expect(((await lastState(page)) as { reason: string }).reason).toContain("意外退出");
  // 窗口和主进程都还活着，页面照常响应
  expect(app.windows()).toHaveLength(1);
  expect(await page.evaluate(() => 1 + 1)).toBe(2);
  expect((await appInfo(page)).architecture).toBe("v2");

  const portsBefore = (await log(page)).ports;
  await restart(page);
  await expect.poll(async () => (await lastState(page))?.phase).toBe("ready");
  await expect.poll(async () => (await log(page)).ports).toBe(portsBefore + 1);
  await expect.poll(async () => (await log(page)).messages.filter((m) => m.type === "hello").length).toBe(2);
  const hellos = (await log(page)).messages.filter((m) => m.type === "hello");
  expect(hellos[1]?.transcript).toEqual([
    { role: "user", text: "记住七" },
    { role: "assistant", text: "收到：记住七。" },
  ]);

  await send(page, { type: "turn/start", turnId: "t2", input: "刚才让你记什么" });
  await expect.poll(async () => endOf((await log(page)).messages, "t2")?.outcome).toBe("done");
  expect(JSON.stringify(gateway.requests.at(-1)?.body.messages)).toContain("记住七");
  await app.close();
});

test("配置写错（模型写法不对）：Worker 报原因，状态崩溃，窗口照常", async () => {
  const { app, page } = await launch({ NEXTEDA_MODEL: "bogus" });
  await connect(page);
  await expect.poll(async () => (await lastState(page))?.phase).toBe("crashed");
  expect(((await lastState(page)) as { reason: string }).reason).toContain("模型写法不对");
  expect(app.windows()).toHaveLength(1);
  await app.close();
});
