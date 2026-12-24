import { mkdirSync, mkdtempSync, readdirSync, readFileSync, statSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";

// 设置和模型小窗（#250、#331）：填密钥、选模型、发一轮；密钥只用系统加密保存，哪里都搜不到明文。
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
  // 传进去的密钥直接用，不用先在设置里点「使用」
  Object.assign(env, { NEXTEDA_USE_ENV_KEYS: "1" }, extra);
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
const dialog = (page: Page) => page.getByRole("region", { name: "设置" });
/** 设置里一家厂商的那一行 */
const row = (page: Page, name: string) => dialog(page).getByRole("region", { name, exact: true });
const status = (page: Page) => pane(page).getByRole("status", { name: "助手状态" });
const modelButton = (page: Page) => pane(page).getByRole("button", { name: /^(模型：|选择模型)/ });
const modelPop = (page: Page) => page.getByRole("dialog", { name: "模型", exact: true });

const workerPid = (app: ElectronApplication) =>
  app.evaluate(({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid);

async function openSettings(page: Page) {
  // 干活时标题栏没有设置：回首页再进
  const settings = page.getByRole("button", { name: "设置", exact: true });
  const home = page.getByRole("button", { name: "回首页" });
  await expect(settings.or(home)).toBeVisible();
  if (await home.isVisible()) await home.click();
  await settings.click();
  await expect(dialog(page)).toBeVisible();
}

/** 展开「其他兼容接口」那一行，填地址、模型和密钥；不点保存 */
async function fillCustom(page: Page, { key, model = "test-model" }: { key?: string; model?: string } = {}) {
  await openSettings(page);
  const custom = row(page, "其他兼容接口");
  await custom.getByRole("button", { name: /^(连接|管理)$/ }).click();
  await custom.getByLabel("协议").selectOption("anthropic-messages");
  await custom.getByLabel("接口地址").fill(gateway.url);
  await custom.getByLabel("模型名").fill(model);
  if (key !== undefined) await custom.getByLabel("自定义兼容端点密钥").fill(key);
  return custom;
}

/** 保存成功后那一行收起来；对话框关掉。助手进程不换 */
async function saveCustom(app: ElectronApplication, page: Page) {
  const before = await workerPid(app);
  const custom = row(page, "其他兼容接口");
  await custom.getByRole("button", { name: "保存", exact: true }).click();
  await expect(custom.getByRole("button", { name: "管理" })).toHaveAttribute("aria-expanded", "false");
  await dialog(page).getByRole("button", { name: "返回" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(status(page)).toHaveText("助手就绪");
  expect(await workerPid(app)).toBe(before);
}

async function send(page: Page, text: string) {
  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill(text);
  await page.keyboard.press("Enter");
}

/**
 * 发一段长话，等这一轮真正结束：回复的字一出来就发下一段会撞上还没结束的这一轮，回车不起作用（停止钮还在）。
 */
async function sendLong(page: Page, i: number) {
  await page
    .getByRole("textbox", { name: "给 NextEDA 的话" })
    .fill(`第 ${i} 段：${"电源轨核对 ".repeat(500)}`);
  await page.keyboard.press("Enter");
  await expect(pane(page).getByRole("log")).toContainText(`收到：第 ${i} 段`);
  await expect(pane(page).getByRole("button", { name: "停止" })).toHaveCount(0);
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
  // 这时一家的密钥都没填：助手进程起来了但回答不了
  await expect(status(page)).toHaveText("还不能回答：没填密钥");
  await expect(modelButton(page)).toHaveText("选择模型");
  await shot(page, "settings-none");
  // 一家都没连接：小窗直接列厂商，点哪家就在设置里展开哪家，带拿密钥的链接（#258）
  for (const [name, link] of [
    ["DeepSeek", "到 DeepSeek 开放平台拿密钥"],
    ["通义千问", "到阿里云百炼（华北 2 北京）拿密钥"],
  ] as const) {
    await modelButton(page).click();
    await modelPop(page).getByRole("button", { name, exact: true }).click();
    await expect(row(page, name).getByRole("button", { name: link })).toBeVisible();
    await dialog(page).getByRole("button", { name: "返回" }).click();
  }
  await fillCustom(page, { key: KEY });
  await shot(page, "settings-dialog");
  await saveCustom(app, page);
  await expect(modelButton(page)).toContainText("test-model");

  await send(page, "你好");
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

  // 重开应用：密钥和选的模型都还在
  const second = await launch();
  await expect(status(second.page)).toHaveText("助手就绪");
  await expect(modelButton(second.page)).toContainText("test-model");
  await openSettings(second.page);
  const custom = row(second.page, "其他兼容接口");
  await custom.getByRole("button", { name: "管理" }).click();
  await expect(custom.getByLabel("自定义兼容端点密钥")).toHaveAttribute(
    "placeholder",
    "已保存，粘贴新的可以替换",
  );
  await dialog(second.page).getByRole("button", { name: "返回" }).click();
  await send(second.page, "再来");
  await expect(pane(second.page).getByRole("log")).toContainText("收到：再来");
  expect(gateway.requests.at(-1)?.apiKey).toBe(KEY);
  await second.app.close();
});

test("小窗里换模型和强度马上生效：助手不重启、对话不丢，一轮中途换的下一轮才用", async () => {
  const env = { ANTHROPIC_API_KEY: KEY, NEXTEDA_BASE_URL: gateway.url };
  const { app, page } = await launch(env);
  await expect(status(page)).toHaveText("助手就绪");
  // 第一句话建了新项目，助手进程换过一次：进程号从这之后记
  await send(page, "第一句");
  await expect(pane(page).getByRole("log")).toContainText("收到：第一句");
  const before = await workerPid(app);
  expect(gateway.requests.at(-1)?.body.model).toBe("claude-sonnet-5-6");

  await modelButton(page).click();
  await modelPop(page).getByRole("button", { name: "Claude Opus 5.6" }).click();
  await modelPop(page).getByRole("button", { name: "高", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(modelButton(page)).toHaveText("Claude Opus 5.6高");
  await send(page, "第二句");
  await expect(pane(page).getByRole("log")).toContainText("收到：第二句");
  const second = gateway.requests.at(-1)?.body;
  expect(second?.model).toBe("claude-opus-5-6");
  expect(JSON.stringify(second)).toContain('"effort":"high"');
  // 换之前说过的话还在发给模型的历史里
  expect(JSON.stringify(second?.messages)).toContain("第一句");
  expect(await workerPid(app)).toBe(before);

  // 一轮中途换：这一轮照旧，停下以后的下一轮用新的
  await send(page, "慢慢说");
  await expect(pane(page).getByRole("button", { name: "停止" })).toBeVisible();
  await modelButton(page).click();
  await modelPop(page).getByRole("button", { name: "Claude Haiku 5.5" }).click();
  await page.keyboard.press("Escape");
  await pane(page).getByRole("button", { name: "停止" }).click();
  await expect(pane(page).getByRole("button", { name: "停止" })).toHaveCount(0);
  await send(page, "第四句");
  await expect(pane(page).getByRole("log")).toContainText("收到：第四句");
  expect(gateway.requests.at(-1)?.body.model).toBe("claude-haiku-5-5");
  await app.close();

  const again = await launch(env);
  await expect(modelButton(again.page)).toHaveText("Claude Haiku 5.5高");
  await again.app.close();
});

test("填错的密钥：说是哪家拒绝了、指到设置，点「打开设置」改对后能用", async () => {
  const { app, page } = await launch();
  await fillCustom(page, { key: "bad-key" });
  await saveCustom(app, page);
  await send(page, "你好");
  await expect(pane(page).getByRole("log")).toContainText("自定义兼容端点 拒绝了这个密钥（HTTP 401）");
  await shot(page, "settings-bad-key");
  await pane(page).getByRole("button", { name: "打开设置" }).click();
  await expect(dialog(page)).toBeVisible();
  const custom = row(page, "其他兼容接口");
  await custom.getByRole("button", { name: "管理" }).click();
  await custom.getByLabel("自定义兼容端点密钥").fill(KEY);
  await saveCustom(app, page);
  await send(page, "好了");
  await expect(pane(page).getByRole("log")).toContainText("收到：好了");
  await app.close();
});

test("额度不足：说余额不足", async () => {
  const { app, page } = await launch();
  await fillCustom(page, { key: KEY });
  await saveCustom(app, page);
  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("欠费了");
  await page.keyboard.press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("余额或额度不足");
  await expect(pane(page).getByRole("button", { name: "打开设置" })).toBeVisible();
  await app.close();
});

test("上下文窗口：自定义端点填 4k 时几轮就折叠，不填按 32K 算、同样几轮不折叠（#238）", async () => {
  // 密钥走环境变量（这台机器能不能加密保存密钥和这里无关），窗口和端点走设置页
  const folded = () =>
    gateway.requests.some((r) => JSON.stringify(r.body.messages).includes("[NextEDA handoff]"));
  const configure = async (page: Page, app: ElectronApplication, window: string) => {
    const custom = await fillCustom(page);
    await custom.getByLabel("上下文窗口").fill(window);
    await shot(page, window ? "settings-window" : "settings-window-default");
    await saveCustom(app, page);
  };

  const first = await launch({ NEXTEDA_CUSTOM_API_KEY: KEY });
  await configure(first.page, first.app, "4k");
  for (let i = 0; i < 4; i++) await sendLong(first.page, i);
  expect(folded()).toBe(true);
  await first.app.close();

  gateway.requests.length = 0;
  await rm(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  await rm(projectDir, { recursive: true, force: true });
  mkdirSync(userData, { recursive: true });
  mkdirSync(projectDir, { recursive: true });
  const second = await launch({ NEXTEDA_CUSTOM_API_KEY: KEY });
  await configure(second.page, second.app, "");
  for (let i = 0; i < 4; i++) await sendLong(second.page, i);
  expect(gateway.requests.length).toBeGreaterThanOrEqual(4);
  expect(folded()).toBe(false);
  await second.app.close();
});

test("上下文窗口没填时从自定义端点的 /models 读：报 4096 的模型几轮就折叠（#238）", async () => {
  const { app, page } = await launch({ NEXTEDA_CUSTOM_API_KEY: KEY });
  await fillCustom(page, { model: "listed-4k" });
  await saveCustom(app, page);
  for (let i = 0; i < 4; i++) await sendLong(page, i);
  expect(gateway.requests.some((r) => JSON.stringify(r.body.messages).includes("[NextEDA handoff]"))).toBe(
    true,
  );
  await app.close();
});

test("上下文窗口写得不对：框下说怎么写，不让保存（#238）", async () => {
  const { app, page } = await launch();
  const custom = await fillCustom(page, { key: KEY });
  const field = custom.getByLabel("上下文窗口");
  await field.fill("32kb");
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(custom.getByRole("alert")).toContainText("32768、32k 或 1m");
  await expect(custom.getByRole("button", { name: "保存", exact: true })).toBeDisabled();
  await shot(page, "settings-window-bad");
  await field.fill("128k");
  await expect(field).toHaveAttribute("aria-invalid", "false");
  await expect(custom.getByRole("alert")).toHaveCount(0);
  await expect(custom.getByRole("button", { name: "保存", exact: true })).toBeEnabled();
  await app.close();
});

test("填写不合格：那一行留着并说原因", async () => {
  const { app, page } = await launch();
  const custom = await fillCustom(page, { model: "m" });
  await custom.getByLabel("接口地址").fill("file:///etc/passwd");
  await custom.getByRole("button", { name: "保存", exact: true }).click();
  await expect(custom.getByRole("alert")).toContainText("http://");
  await expect(custom.getByLabel("接口地址")).toHaveValue("file:///etc/passwd");
  await app.close();
});
