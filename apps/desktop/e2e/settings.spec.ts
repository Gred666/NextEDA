import { mkdirSync, mkdtempSync, readdirSync, readFileSync, statSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";

// 设置页（#250）：填密钥、选模型、发一轮；密钥只用系统加密保存，哪里都搜不到明文。
// 不给任何厂商环境变量：模型和密钥全部来自设置页，端点是本机网关（自定义兼容端点，Anthropic 协议）。
const SHOTS = process.env.NEXTEDA_SCREENSHOTS;
const SCHEME = process.env.NEXTEDA_SCHEME === "dark" ? "dark" : "light";
const KEY = "sk-custom-e2e-0123456789";

let gateway: Gateway;
let userData: string;
let projectDir: string;

test.beforeEach(async () => {
  gateway = await startGateway();
  userData = mkdtempSync(join(tmpdir(), "nexteda-userdata-"));
  projectDir = mkdtempSync(join(tmpdir(), "nexteda-settings-proj-"));
});
test.afterEach(async () => {
  await gateway.close();
  // Chromium 刚退出时还占着几个文件，重试几次
  await rm(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  await rm(projectDir, { recursive: true, force: true });
});

async function launch(extra: Record<string, string> = {}): Promise<{ app: ElectronApplication; page: Page }> {
  const env = { ...process.env, NEXTEDA_PROJECT_DIR: projectDir, NEXTEDA_TRUST: "1" } as Record<
    string,
    string
  >;
  // 不让开发机上自己的密钥或模型设置混进来
  for (const name of [
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "NEXTEDA_MODEL",
    "NEXTEDA_BASE_URL",
  ]) {
    delete env[name];
  }
  Object.assign(env, extra);
  const app = await electron.launch({
    args: [".", `--user-data-dir=${userData}`, "--force-device-scale-factor=1"],
    cwd: join(__dirname, ".."),
    env,
  });
  const page = await app.firstWindow();
  if (SHOTS) {
    mkdirSync(SHOTS, { recursive: true });
    // Shots are of the settled state: an entry animation caught half way reads as a washed-out panel.
    await page.emulateMedia({ colorScheme: SCHEME, reducedMotion: "reduce" });
  }
  return { app, page };
}

const shot = (page: Page, name: string) =>
  SHOTS ? page.screenshot({ path: join(SHOTS, `${name}-${SCHEME}.png`) }) : Promise.resolve(undefined);
const pane = (page: Page) => page.getByRole("region", { name: "和 NextEDA 团队对话" });
const dialog = (page: Page) => page.getByRole("dialog", { name: "模型与密钥" });

const workerPid = (app: ElectronApplication) =>
  app.evaluate(({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid);

/** 保存设置会换一个新的 Worker 进程；等到换成了新的、并且就绪（只看状态文字会碰上换之前的旧「就绪」） */
async function saveAndWaitForRestart(app: ElectronApplication, page: Page) {
  const before = await workerPid(app);
  await dialog(page).getByRole("button", { name: "保存" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect.poll(() => workerPid(app)).not.toBe(before);
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
}

async function fillSettings(page: Page, key: string, model = "test-model") {
  await page.getByRole("button", { name: "模型与密钥" }).click();
  await expect(dialog(page)).toBeVisible();
  await dialog(page).getByLabel("主要厂商").selectOption("custom");
  await dialog(page).getByLabel("主要模型名").fill(model);
  await dialog(page).getByLabel("协议").selectOption("anthropic-messages");
  await dialog(page).getByLabel("网址").fill(gateway.url);
  await dialog(page).getByLabel("自定义兼容端点密钥").fill(key);
}

/** 目录下所有文件的内容里有没有这段文字 */
function filesContaining(root: string, needle: string): string[] {
  const hits: string[] = [];
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      let stat: ReturnType<typeof statSync>;
      try {
        stat = statSync(path);
      } catch {
        continue; // 被 Chromium 占着的临时文件
      }
      if (stat.isDirectory()) walk(path);
      else if (stat.size < 20_000_000) {
        try {
          if (readFileSync(path).includes(needle)) hits.push(path);
        } catch {
          // 被占用，读不了
        }
      }
    }
  };
  walk(root);
  return hits;
}

test("填密钥、选模型、发一轮；密钥加密保存，哪里都搜不到明文，重开应用还在", async () => {
  const { app, page } = await launch();
  // 这时一家的密钥都没填：助手进程起来了但回答不了，状态说实话
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("还不能回答：没填密钥");
  await shot(page, "settings-none");
  // DeepSeek、通义千问：选了厂商就带出默认模型名和拿密钥的链接（#258）；不保存、不发请求
  await page.getByRole("button", { name: "模型与密钥" }).click();
  for (const [id, model, link] of [
    ["deepseek", "deepseek-flash", "到 DeepSeek 开放平台拿密钥"],
    ["qwen", "qwen4-max", "到阿里云百炼（华北 2 北京）拿密钥"],
  ] as const) {
    await dialog(page).getByLabel("主要厂商").selectOption(id);
    await expect(dialog(page).getByLabel("主要模型名")).toHaveValue(model);
    await expect(dialog(page).getByRole("button", { name: link })).toBeVisible();
  }
  await shot(page, "settings-qwen");
  await dialog(page).getByRole("button", { name: "取消" }).click();
  await fillSettings(page, KEY);
  await shot(page, "settings-dialog");
  await saveAndWaitForRestart(app, page); // Worker 用新设置重启了
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");

  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("你好");
  await page.keyboard.press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：你好");
  expect(gateway.requests[0]?.apiKey).toBe(KEY);
  // 自定义端点不是 Anthropic 本家：缓存退回 5 分钟，不带它可能不认的 ttl
  expect(JSON.stringify(gateway.requests[0]?.body.system)).not.toContain("ttl");
  await shot(page, "settings-reply");

  // 渲染进程：接口只给「已保存」，页面里没有密钥
  const view = await page.evaluate(() =>
    (globalThis as unknown as { nexteda: { settings: { get(): Promise<unknown> } } }).nexteda.settings.get(),
  );
  expect(JSON.stringify(view)).not.toContain(KEY);
  expect(JSON.stringify(view)).toContain('"custom":true');
  expect(await page.content()).not.toContain(KEY);
  // 磁盘：用户数据目录、项目目录（含会话文件）里都搜不到明文
  expect(filesContaining(userData, KEY)).toEqual([]);
  expect(filesContaining(projectDir, KEY)).toEqual([]);
  expect(readdirSync(userData)).toContain("secrets.json");
  expect(readFileSync(join(userData, "secrets.json"), "utf8")).toContain("custom");
  await app.close();

  // 重开应用：密钥还在，不用再填
  const second = await launch();
  await expect(pane(second.page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await second.page.getByRole("button", { name: "模型与密钥" }).click();
  await expect(dialog(second.page).getByLabel("自定义兼容端点密钥")).toHaveAttribute(
    "placeholder",
    "已保存，留空保持不变",
  );
  await dialog(second.page).getByRole("button", { name: "取消" }).click();
  await second.page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("再来");
  await second.page.keyboard.press("Enter");
  await expect(pane(second.page).getByRole("log")).toContainText("收到：再来");
  expect(gateway.requests.at(-1)?.apiKey).toBe(KEY);
  await second.app.close();
});

test("填错的密钥：说是哪家拒绝了、指到设置，点「打开设置」打开对话框", async () => {
  const { app, page } = await launch();
  await fillSettings(page, "bad-key");
  await saveAndWaitForRestart(app, page);
  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("你好");
  await page.keyboard.press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("自定义兼容端点 拒绝了这个密钥（HTTP 401）");
  await shot(page, "settings-bad-key");
  await pane(page).getByRole("button", { name: "打开设置" }).click();
  await expect(dialog(page)).toBeVisible();
  // 改对密钥后能用
  await dialog(page).getByLabel("自定义兼容端点密钥").fill(KEY);
  await saveAndWaitForRestart(app, page);
  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("好了");
  await page.keyboard.press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：好了");
  await app.close();
});

test("额度不足：说余额不足", async () => {
  const { app, page } = await launch();
  await fillSettings(page, KEY);
  await saveAndWaitForRestart(app, page);
  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("欠费了");
  await page.keyboard.press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("余额或额度不足");
  await expect(pane(page).getByRole("button", { name: "打开设置" })).toBeVisible();
  await app.close();
});

test("上下文窗口：自定义端点填 4k 时几轮就折叠，不填按 32K 算、同样几轮不折叠（#238）", async () => {
  // 密钥走环境变量（这台机器能不能加密保存密钥和这里无关），窗口和端点走设置页
  const sendLong = async (page: Page, n: number) => {
    for (let i = 0; i < n; i++) {
      await page
        .getByRole("textbox", { name: "给 NextEDA 的话" })
        .fill(`第 ${i} 段：${"电源轨核对 ".repeat(500)}`);
      await page.keyboard.press("Enter");
      await expect(pane(page).getByRole("log")).toContainText(`收到：第 ${i} 段`);
    }
  };
  const folded = () =>
    gateway.requests.some((r) => JSON.stringify(r.body.messages).includes("[NextEDA handoff]"));
  const configure = async (page: Page, app: ElectronApplication, window: string) => {
    await page.getByRole("button", { name: "模型与密钥" }).click();
    await dialog(page).getByLabel("主要厂商").selectOption("custom");
    await dialog(page).getByLabel("主要模型名").fill("test-model");
    await dialog(page).getByLabel("主要上下文窗口").fill(window);
    await dialog(page).getByLabel("协议").selectOption("anthropic-messages");
    await dialog(page).getByLabel("网址").fill(gateway.url);
    await shot(page, window ? "settings-window" : "settings-window-default");
    await saveAndWaitForRestart(app, page);
  };

  const first = await launch({ NEXTEDA_CUSTOM_API_KEY: KEY });
  await configure(first.page, first.app, "4k");
  await sendLong(first.page, 4);
  expect(folded()).toBe(true);
  await first.app.close();

  gateway.requests.length = 0;
  await rm(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  await rm(projectDir, { recursive: true, force: true });
  mkdirSync(userData, { recursive: true });
  mkdirSync(projectDir, { recursive: true });
  const second = await launch({ NEXTEDA_CUSTOM_API_KEY: KEY });
  await configure(second.page, second.app, "");
  await sendLong(second.page, 4);
  expect(gateway.requests.length).toBeGreaterThanOrEqual(4);
  expect(folded()).toBe(false);
  await second.app.close();
});

test("上下文窗口没填时从自定义端点的 /models 读：报 4096 的模型几轮就折叠（#238）", async () => {
  const { app, page } = await launch({ NEXTEDA_CUSTOM_API_KEY: KEY });
  await page.getByRole("button", { name: "模型与密钥" }).click();
  await dialog(page).getByLabel("主要厂商").selectOption("custom");
  await dialog(page).getByLabel("主要模型名").fill("listed-4k");
  await dialog(page).getByLabel("协议").selectOption("anthropic-messages");
  await dialog(page).getByLabel("网址").fill(gateway.url);
  await saveAndWaitForRestart(app, page);
  for (let i = 0; i < 4; i++) {
    await page
      .getByRole("textbox", { name: "给 NextEDA 的话" })
      .fill(`第 ${i} 段：${"电源轨核对 ".repeat(500)}`);
    await page.keyboard.press("Enter");
    await expect(pane(page).getByRole("log")).toContainText(`收到：第 ${i} 段`);
  }
  expect(gateway.requests.some((r) => JSON.stringify(r.body.messages).includes("[NextEDA handoff]"))).toBe(
    true,
  );
  await app.close();
});

test("上下文窗口写得不对：框下说怎么写，保存时不带窗口（#238）", async () => {
  const { app, page } = await launch();
  await page.getByRole("button", { name: "模型与密钥" }).click();
  const field = dialog(page).getByLabel("主要上下文窗口");
  await field.fill("32kb");
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(dialog(page).getByRole("alert")).toContainText("32768、32k 或 1m");
  await shot(page, "settings-window-bad");
  await field.fill("128k");
  await expect(field).toHaveAttribute("aria-invalid", "false");
  await expect(dialog(page).getByRole("alert")).toHaveCount(0);
  // 换厂商：上一个模型的窗口清掉
  await dialog(page).getByLabel("主要厂商").selectOption("qwen");
  await expect(field).toHaveValue("");
  await app.close();
});

test("填写不合格：对话框留着并说原因，不关、不重启", async () => {
  const { app, page } = await launch();
  await page.getByRole("button", { name: "模型与密钥" }).click();
  await dialog(page).getByLabel("主要厂商").selectOption("custom");
  await dialog(page).getByLabel("主要模型名").fill("m");
  await dialog(page).getByLabel("网址").fill("file:///etc/passwd");
  await dialog(page).getByRole("button", { name: "保存" }).click();
  await expect(dialog(page).getByRole("alert")).toContainText("http://");
  await expect(dialog(page)).toBeVisible();
  await app.close();
});
