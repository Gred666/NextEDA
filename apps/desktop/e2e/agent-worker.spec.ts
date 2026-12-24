import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";
import { freshUserData } from "./user-data";

// Agent Worker 的进程与安全属性。对话界面本身（发送、停止、崩溃恢复）在 chat-ui.spec.ts。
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
    args: [".", freshUserData()],
    cwd: join(__dirname, ".."),
    env: {
      ...process.env,
      ANTHROPIC_API_KEY: API_KEY,
      NEXTEDA_USE_ENV_KEYS: "1",
      NEXTEDA_BASE_URL: gateway.url,
      NEXTEDA_PROJECT_DIR: projectDir,
      NEXTEDA_TRUST: "1",
      ...env,
    },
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
