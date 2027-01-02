import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type ElectronApplication, expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";
import { dropUserData, launchApp } from "./launch";

// 设 NEXTEDA_SCREENSHOTS=<目录> 时，关键状态顺手截图（design/设计.md 第 9 节）；亮暗靠模拟页面的 prefers-color-scheme
const SHOTS = process.env.NEXTEDA_SCREENSHOTS;
const SCHEME = process.env.NEXTEDA_SCHEME === "dark" ? "dark" : "light";

let gateway: Gateway;
let projectDir: string;
let userData: string;

test.beforeEach(async () => {
  gateway = await startGateway();
  projectDir = mkdtempSync(join(tmpdir(), "nexteda-chat-e2e-"));
  userData = mkdtempSync(join(tmpdir(), "nexteda-chat-e2e-ud-"));
});
test.afterEach(async () => {
  await dropUserData(userData);
  await gateway.close();
  rmSync(projectDir, { recursive: true, force: true });
});

async function launch(): Promise<{ app: ElectronApplication; page: Page }> {
  const env = {
    ...process.env,
    ANTHROPIC_API_KEY: "sk-ant-e2e-secret-0123456789",
    NEXTEDA_BASE_URL: gateway.url,
    NEXTEDA_PROJECT_DIR: projectDir,
    NEXTEDA_TRUST: "1",
  };
  const app = await launchApp(userData, env, SHOTS ? ["--force-device-scale-factor=1"] : []);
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
const box = (page: Page) => page.getByRole("textbox", { name: "给 NextEDA 的话" });

test("发一轮：回车发送，回复流式出现，发送钮回到可用", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await shot(page, "chat-empty");

  await box(page).fill("我想做一块 SHT40 温湿度小板，3.3 V 供电，I2C 输出，尺寸不超过 20 mm");
  await expect(page.getByRole("button", { name: "发送" })).toBeEnabled();
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：我想做一块 SHT40 温湿度小板");
  await expect(box(page)).toHaveValue("");
  await expect(page.getByRole("button", { name: "发送" })).toBeDisabled(); // 空输入
  await shot(page, "chat-reply");
  await app.close();
});

test("助手的 Markdown：表格、代码块、列表、https 链接渲染出来；原始 HTML、javascript: 链接、图片不生效", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  // 主进程里记下想打开的外部链接，不真的开浏览器
  await app.evaluate(({ shell }) => {
    const opened: string[] = [];
    (globalThis as unknown as { __opened: string[] }).__opened = opened;
    shell.openExternal = (async (url: string) => {
      opened.push(url);
    }) as unknown as typeof shell.openExternal;
  });
  await box(page).fill("给我一段 Markdown 的选型结论");
  await box(page).press("Enter");
  const log = pane(page).getByRole("log");
  await expect(log.locator("table")).toBeVisible();
  await expect(log.locator("td").first()).toHaveText("R1");
  await expect(log.locator("pre code")).toContainText("int pull_up = 10000;");
  await expect(log.locator("pre code")).toContainText("<b>不是标签</b>"); // 代码里的尖括号是文字
  await expect(log.locator("li")).toHaveCount(2);
  await expect(log.locator("strong")).toHaveText("STM32G0");
  await shot(page, "chat-markdown");

  // 没有任何东西生效：没有图片、没有脚本被执行、危险链接不是链接
  await expect(log.locator("img")).toHaveCount(0);
  await expect(log.getByText("[图片：图]")).toBeVisible();
  await expect(log.getByText("坏链接")).toBeVisible();
  expect(await log.locator("a").count()).toBe(1);
  expect(await page.evaluate(() => (globalThis as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
  await expect(log).toContainText('<img src=x onerror="window.__pwned=1">'); // 当文字显示

  // 点 https 链接：页面不跳走，交给主进程用系统浏览器打开
  await log.getByRole("link", { name: "官网" }).click();
  await expect
    .poll(() => app.evaluate(() => (globalThis as unknown as { __opened: string[] }).__opened))
    .toEqual(["https://example.com/datasheet.pdf"]);
  expect(page.url()).toMatch(/index\.html/);

  // 主进程自己也核对：页面（或页面里被攻破的脚本）直接要求打开危险地址，一概不开
  const refused = await page.evaluate(async () => {
    const bridge = (globalThis as unknown as { nexteda: { openExternal(url: string): Promise<boolean> } })
      .nexteda;
    return Promise.all(
      [
        "javascript:alert(1)",
        "file:///C:/Windows/System32/calc.exe",
        "https://nexteda.com@evil.example/",
        "ms-msdt:/id",
      ].map((u) => bridge.openExternal(u)),
    );
  });
  expect(refused).toEqual([false, false, false, false]);
  expect(await app.evaluate(() => (globalThis as unknown as { __opened: string[] }).__opened)).toEqual([
    "https://example.com/datasheet.pdf",
  ]);
  await app.close();
});

test("Shift+Enter 换行不发送；空白不能发", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("   ");
  await expect(page.getByRole("button", { name: "发送" })).toBeDisabled();
  await box(page).fill("第一行");
  await box(page).press("Shift+Enter");
  await box(page).pressSequentially("第二行");
  await expect(box(page)).toHaveValue("第一行\n第二行");
  expect(gateway.requests).toHaveLength(0);
  await app.close();
});

test("输入法组字时的回车不发送，上屏后回车才发（CDP 模拟组字）", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).focus();
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Input.imeSetComposition", { text: "gai", selectionStart: 3, selectionEnd: 3 });
  await page.keyboard.press("Enter");
  expect(gateway.requests).toHaveLength(0);
  await cdp.send("Input.insertText", { text: "改 R1" });
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：改 R1");
  expect(gateway.requests).toHaveLength(1);
  await app.close();
});

test("停止：同一个位置的按钮变成停止，点了回复停在半截并标「已停止」", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("慢慢说");
  await box(page).press("Enter");
  const stop = page.getByRole("button", { name: "停止" });
  await expect(stop).toBeVisible();
  await expect(pane(page).getByRole("log")).toContainText("字字字");
  await shot(page, "chat-streaming");
  await stop.click();
  await expect(pane(page).getByRole("log")).toContainText("已停止");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await expect.poll(() => gateway.aborted()).toBe(1);
  // 停了以后接着说
  await box(page).fill("再来一句");
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：再来一句");
  await app.close();
});

test("模型忙：每次重试前说一声，接通后照常回；等着的时候停止立刻有效", async () => {
  const { app, page } = await launch();
  const log = pane(page).getByRole("log");
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("你忙吗");
  await box(page).press("Enter");
  await expect(log).toContainText("模型服务正忙，1 秒后再试（第 2 次）。");
  await expect(log).toContainText(/模型服务正忙，[12] 秒后再试（第 3 次）。/);
  await expect(log).toContainText("收到：你忙吗");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await shot(page, "retry");
  if (SHOTS) {
    await page.setViewportSize({ width: 480, height: 720 });
    await shot(page, "retry-narrow");
  }

  await box(page).fill("一直忙");
  await box(page).press("Enter");
  // 第 4 次之前要等 2 到 4 秒
  await expect(log).toContainText("后再试（第 4 次）。");
  await shot(page, "retry-waiting-narrow");
  const sent = gateway.requests.length;
  await page.getByRole("button", { name: "停止" }).click();
  await expect(log).toContainText("已停止", { timeout: 1_500 });
  expect(gateway.requests).toHaveLength(sent);
  await app.close();
});

test("杀掉 Worker：窗口不崩，出现退出提示和重新启动；重启后对话恢复、能接着说", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("记住七");
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：记住七");
  // 文字出完不等于这一轮结束：会话是一轮跑完才落盘的，要等停止钮消失再杀（CI 上快，不等会赶在落盘之前）
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);

  const pid = await app.evaluate(
    ({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid,
  );
  process.kill(pid as number);
  const alert = pane(page).getByRole("alert");
  await expect(alert).toContainText("意外退出");
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手已退出");
  await expect(page.getByRole("button", { name: "发送" })).toBeDisabled();
  await shot(page, "chat-crashed");

  await alert.getByRole("button", { name: "重新启动" }).click();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await expect(alert).toHaveCount(0);
  await expect(pane(page).getByRole("log")).toContainText("收到：记住七"); // 从会话文件恢复
  await box(page).fill("刚才让你记什么");
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("收到：刚才让你记什么");
  expect(JSON.stringify(gateway.requests.at(-1)?.body.messages)).toContain("记住七");
  await app.close();
});

test("说了要做却停下：提醒一次，接着做完；重开后那一行还在，不是用户的话", async () => {
  await gateway.close();
  // 网关看最后一句用户的话：提醒也是一条，回给它的是一次真的工具调用
  gateway = await startGateway((said, done) => {
    if (said.includes("[NextEDA reminder]"))
      return done === 0
        ? { say: "好，现在算。", tool: "run_tool_script", input: { code: "return 3.3 / 4700;" } }
        : { say: "上拉电流约 0.7 mA，在允许范围内。" };
    return { say: said.includes("算一下") ? "原理图读完了，接下来我去计算上拉电流。" : "DRC 没有问题。" };
  });
  let { app, page } = await launch();
  const log = () => pane(page).getByRole("log");
  const line = () => log().getByText("说了要做却停下了，已自动提醒一次", { exact: true });
  const idle = () => expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  // 做完了的回复不提醒
  await box(page).fill("检查过了吗");
  await box(page).press("Enter");
  await expect(log()).toContainText("DRC 没有问题。");
  await idle();
  await expect(line()).toHaveCount(0);

  await box(page).fill("算一下上拉电流");
  await box(page).press("Enter");
  await expect(log()).toContainText("上拉电流约 0.7 mA，在允许范围内。");
  await idle();
  const inOrder = /接下来我去计算上拉电流。说了要做却停下了，已自动提醒一次好，现在算。.*上拉电流约 0\.7 mA/s;
  await expect(line()).toHaveCount(1);
  await expect(log()).toContainText(inOrder);
  await expect(log()).not.toContainText("NextEDA reminder");
  expect((await log().textContent())?.split("接下来我去计算上拉电流。")).toHaveLength(2);
  // 一次普通的，三次这一轮的：说了要做、提醒后调工具、说结果
  expect(gateway.requests).toHaveLength(4);
  await shot(page, "nudge-live");
  if (SHOTS) {
    await page.setViewportSize({ width: 480, height: 720 });
    await shot(page, "nudge-narrow");
  }

  await app.close();
  ({ app, page } = await launch());
  await expect(line()).toHaveCount(1);
  await expect(log()).toContainText(inOrder);
  await expect(log()).not.toContainText("NextEDA reminder");
  // 只有用户自己说的两句画成用户的话
  await expect(log().locator("[class*=user]")).toHaveText(["检查过了吗", "算一下上拉电流"]);
  await shot(page, "nudge-reopened");
  await app.close();
});

test("页面崩了、没跑完的一轮还在，窗口也关得掉", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("慢慢数");
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("字字");
  const shut = () => app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  await shut();
  await expect(page.getByRole("dialog", { name: "停下正在做的事，关掉窗口吗？" })).toBeVisible();
  const gone = app.waitForEvent("close");
  await app.evaluate(
    ({ BrowserWindow }) =>
      new Promise<void>((done) => {
        const contents = BrowserWindow.getAllWindows()[0]?.webContents;
        contents?.once("render-process-gone", () => done());
        contents?.forcefullyCrashRenderer();
      }),
  );
  await shut().catch(() => {});
  await gone;
});

test("关最小化的窗口：先露出来再问，慢慢想也不会自己关；页面卡死、没人回话，几秒后照常关", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("慢慢数");
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("字字");
  const minimized = () =>
    app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.isMinimized());
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.minimize());
  await expect.poll(minimized).toBe(true);
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  const ask = page.getByRole("dialog", { name: "停下正在做的事，关掉窗口吗？" });
  await expect(ask).toBeVisible();
  await expect.poll(minimized).toBe(false);
  // 比主进程等页面回话的 5 秒长
  await page.waitForTimeout(5500);
  await expect(ask).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog")).toHaveCount(0);

  // 放进定时器：这一句先回来，卡死的页面不会再答话。等它真卡住再关：在后台的窗口定时器会被放慢，先关的话页面还答得上
  const stuck = page.waitForEvent("console", (message) => message.text() === "卡死");
  await page.evaluate(() => {
    setTimeout(() => {
      console.log("卡死");
      for (;;);
    });
  });
  await stuck;
  const gone = app.waitForEvent("close");
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  await gone;
});

test("在跑的一轮遇到 Worker 崩溃：这一轮标失败并说原因", async () => {
  const { app, page } = await launch();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await box(page).fill("慢慢说");
  await box(page).press("Enter");
  await expect(pane(page).getByRole("log")).toContainText("字字字");
  const pid = await app.evaluate(
    ({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid,
  );
  process.kill(pid as number);
  await expect(pane(page).getByRole("log")).toContainText("这一轮没有完成");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await app.close();
});

// 两种情况各起一个测试：同一份数据开第二次时对话已经恢复，不在首页，量不到东西
for (const [reducedMotion, moves, name] of [
  ["no-preference", 1, "首页到对话：输入框滑过去"],
  ["reduce", 0, "首页到对话：减少动态效果时直接换位置"],
] as const) {
  test(name, async () => {
    const { app, page } = await launch();
    await page.emulateMedia({ reducedMotion });
    await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
    await expect(pane(page).getByRole("heading", { name: "想做一块什么板子？" })).toBeVisible();
    // 动画只有几百毫秒：记下谁调过，不靠赶时间去看
    await page.evaluate(() => {
      type Animate = (this: { tagName: string }, ...args: unknown[]) => unknown;
      const w = globalThis as unknown as { __moves: number; Element: { prototype: { animate: Animate } } };
      w.__moves = 0;
      const animate = w.Element.prototype.animate;
      w.Element.prototype.animate = function (...args) {
        if (this.tagName === "FORM") w.__moves += 1;
        return animate.apply(this, args);
      };
    });
    await box(page).fill("做一块板");
    await box(page).press("Enter");
    await expect(pane(page).getByRole("log")).toContainText("收到：做一块板");
    expect(await page.evaluate(() => (globalThis as unknown as { __moves: number }).__moves)).toBe(moves);
    await app.close();
  });
}
