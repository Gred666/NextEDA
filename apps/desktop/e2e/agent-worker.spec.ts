import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type ElectronApplication, expect, type Page, test } from "@playwright/test";
import type { ClientMessage, ServerMessage } from "../src/shared/agent-protocol";
import type { WorkflowAction, WorkflowsState } from "../src/shared/workflows";
import { type Gateway, startGateway } from "./gateway";
import { dropUserData, launchApp } from "./launch";

// Agent Worker 的进程与安全属性。对话界面本身（发送、停止、崩溃恢复）在 chat-ui.spec.ts。
const API_KEY = "sk-ant-e2e-secret-0123456789";
let gateway: Gateway;
let projectDir: string;
let userData: string;

test.beforeEach(async () => {
  gateway = await startGateway();
  projectDir = mkdtempSync(join(tmpdir(), "nexteda-desktop-e2e-"));
  userData = mkdtempSync(join(tmpdir(), "nexteda-desktop-e2e-ud-"));
});
test.afterEach(async () => {
  await dropUserData(userData);
  await gateway.close();
  rmSync(projectDir, { recursive: true, force: true });
});

async function launch(env: Record<string, string> = {}): Promise<{ app: ElectronApplication; page: Page }> {
  const app = await launchApp(userData, {
    ...process.env,
    ANTHROPIC_API_KEY: API_KEY,
    NEXTEDA_BASE_URL: gateway.url,
    NEXTEDA_PROJECT_DIR: projectDir,
    NEXTEDA_TRUST: "1",
    ...env,
  });
  const page = await app.firstWindow();
  return { app, page };
}

const status = (page: Page) =>
  page.getByRole("region", { name: "和 NextEDA 团队对话" }).getByRole("status", { name: "助手状态" });

test("Agent 跑在独立的 utility 进程；渲染进程在端口上收到的一切里没有密钥", async () => {
  const { app, page } = await launch();
  // 页面脚本之前就挂上：把这个页面收到的每一条端口消息抄一份。页面的界面代码照常用端口
  await page.addInitScript(() => {
    const seen: unknown[] = [];
    (globalThis as unknown as { __seen: unknown[] }).__seen = seen;
    const proto = (globalThis as unknown as { MessagePort: { prototype: object } }).MessagePort.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, "onmessage");
    Object.defineProperty(proto, "onmessage", {
      configurable: true,
      get: original?.get,
      set(handler: ((e: { data: unknown }) => void) | null) {
        const tee = handler
          ? (e: { data: unknown }) => {
              seen.push(e.data);
              handler(e);
            }
          : null;
        original?.set?.call(this, tee);
      },
    });
  });
  // 初次加载没完成时重载会 ERR_ABORTED（docs/PITFALLS/desktop.md）
  await page.waitForLoadState("load");
  await page.reload();
  await expect(status(page)).toHaveText("助手就绪");

  // 窗口入口不能顺手 require Worker 的包（共用模块没分出去时会这样），否则 Agent 又跑回主进程里
  const mainEntry = readFileSync(join(__dirname, "../out/main/index.js"), "utf8");
  expect(mainEntry).not.toMatch(/require\(["']\.\/agent-worker/);
  const metrics = await app.evaluate(({ app: a }) =>
    a.getAppMetrics().map((m) => ({ type: m.type, name: m.name })),
  );
  expect(metrics).toContainEqual({ type: "Utility", name: "NextEDA Agent Worker" });

  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("你好");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("log")).toContainText("收到：你好。");
  expect(gateway.requests[0]?.apiKey).toBe(API_KEY);
  // 桌面端是人在回路里，常停顿超过 5 分钟：Anthropic 的前缀缓存用 1 小时
  // 看尾部断点：默认的 mixed 只有静态前缀是 1 小时、尾部是 5 分钟，只有显式设 1h 尾部才是 1 小时
  const lastUser = gateway.requests[0]?.body.messages.at(-1)?.content as
    | { cache_control?: unknown }[]
    | undefined;
  expect(lastUser?.at(-1)?.cache_control).toEqual({ type: "ephemeral", ttl: "1h" });

  const seen = await page.evaluate(() => (globalThis as unknown as { __seen: unknown[] }).__seen);
  expect(seen.length).toBeGreaterThan(3); // hello、文字、用量、结束
  const everythingTheRendererSaw = JSON.stringify(seen) + (await page.content());
  expect(everythingTheRendererSaw).not.toContain(API_KEY);
  await app.close();
});

test("配置写错（模型写法不对）：界面说原因，窗口照常", async () => {
  const { app, page } = await launch({ NEXTEDA_MODEL: "bogus" });
  await expect(page.getByRole("alert")).toContainText("模型写法不对");
  expect(app.windows()).toHaveLength(1);
  await app.close();
});

/** 页面里用到的那几样；这份测试按 Node 的类型查，没有 DOM 的 */
interface PagePort {
  postMessage(message: unknown): void;
  addEventListener(type: "message", listen: (e: { data: unknown }) => void): void;
}
interface PortWorld {
  __port: PagePort;
  __got: unknown[];
  addEventListener(type: "message", listen: (e: { data: unknown; ports: PagePort[] }) => void): void;
}

test("流程在真的助手进程里跑：项目带来的先同意，跑到要问人停下，答了接着跑完", async () => {
  mkdirSync(join(projectDir, ".nexteda", "workflows"), { recursive: true });
  writeFileSync(
    join(projectDir, ".nexteda", "workflows", "draw.yaml"),
    "name: 画完先问\ndescription: 画一版，问过再交\nsteps:\n" +
      "  draw: { role: lead, do: 画 }\n" +
      "  ok: { confirm: 行吗, needs: draw }\n" +
      "  ship: { role: lead, do: 交, needs: ok }\n",
  );
  writeFileSync(
    join(projectDir, ".nexteda", "workflows", "带密钥.yaml"),
    `name: 带密钥\ndescription: 用 ${API_KEY}\nsteps:\n  a: { role: lead, do: 画 }\n`,
  );
  const { page } = await launch();
  // 界面还没有流程页：从页面这一头直接用同一个端口
  await page.addInitScript(() => {
    const world = globalThis as unknown as PortWorld;
    world.__got = [];
    world.addEventListener("message", ({ data, ports: [port] }) => {
      if (!port || (data as { channel?: unknown } | null)?.channel !== "nexteda:agent-port") return;
      world.__port = port;
      port.addEventListener("message", (e) => world.__got.push(e.data));
    });
  });
  await page.waitForLoadState("load");
  await page.reload();
  await expect(status(page)).toHaveText("助手就绪");
  const send = (message: ClientMessage) =>
    page.evaluate((m) => (globalThis as unknown as PortWorld).__port.postMessage(m), message);
  const act = (action: WorkflowAction) => send({ type: "workflow/do", action });
  const got = () =>
    page.evaluate(() => (globalThis as unknown as PortWorld).__got) as Promise<ServerMessage[]>;
  const now = async (): Promise<WorkflowsState | undefined> =>
    (await got()).flatMap((m) => (m.type === "workflows" ? [m.state] : [])).at(-1);

  await act({ do: "load" });
  await expect
    .poll(async () => (await now())?.listed.find((w) => w.id === "带密钥")?.description)
    .toBe("用 [已隐藏]");
  await act({ do: "check", id: "带密钥", inputs: {} });
  await expect
    .poll(async () => (await now())?.checked?.problems[0]?.message)
    .toContain("「流程文件」里像是有密钥");
  await act({ do: "start", id: "draw", inputs: {} });
  await expect.poll(async () => (await now())?.checked?.approval).toMatch(/^[0-9a-f]{64}$/);
  expect((await now())?.run).toBeUndefined();
  const digest = (await now())?.checked?.approval ?? "";
  await act({ do: "start", id: "draw", inputs: {}, digest });
  // 刚起跑就说话：不接，说为什么
  await send({ type: "turn/start", turnId: "t-busy", input: "在吗" });
  await expect
    .poll(async () => (await got()).find((m) => m.type === "turn/end"))
    .toMatchObject({ outcome: "failed", message: expect.stringContaining("流程正在跑") });
  await expect.poll(async () => (await now())?.run?.paused?.reason).toBe("confirm");
  const asking = (await now())?.run?.steps[1];
  expect(asking?.status).toBe("asking");
  await act({ do: "answer", step: "ok", asked: asking?.runs ?? 0, choice: "approve", note: "" });
  await expect.poll(async () => (await now())?.run?.status).toBe("completed");
  expect(JSON.stringify(await got())).not.toContain(API_KEY);
});
