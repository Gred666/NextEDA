import { mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { type ElectronApplication, expect, type Page, test } from "@playwright/test";
import { keepBoard, keepSheet } from "../src/main/kept-pictures";
import { ProjectStore } from "../src/main/project-store";
import { type Gateway, startGateway } from "./gateway";
import { launchApp } from "./launch";
import { drawnBoard, realSheet } from "./sheets";

// 首页「我的板子」（#331）。不需要宿主程序：宿主指到一个不存在的地方，只验首页自己的事。
const apps = new Set<ElectronApplication>();
let gateway: Gateway;
let root: string;

test.beforeEach(async () => {
  gateway = await startGateway();
  root = mkdtempSync(join(tmpdir(), "nexteda-home-"));
});
test.afterEach(async () => {
  for (const app of apps) await app.close().catch(() => {});
  apps.clear();
  await gateway.close();
  await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

const folder = (name: string) => {
  const path = join(root, name);
  mkdirSync(path, { recursive: true });
  return path;
};

async function launch(): Promise<{ app: ElectronApplication; page: Page }> {
  const env = {
    ...process.env,
    ANTHROPIC_API_KEY: "sk-ant-e2e-home-0123456789",
    NEXTEDA_BASE_URL: gateway.url,
    NEXTEDA_HOST_BIN: join(root, "没有这个程序"),
  } as Record<string, string>;
  delete env.NEXTEDA_PROJECT_DIR;
  delete env.NEXTEDA_TRUST;
  const app = await launchApp(folder("userData"), env, ["--force-device-scale-factor=1"]);
  apps.add(app);
  return { app, page: await app.firstWindow() };
}

const SHOTS = process.env.NEXTEDA_SCREENSHOTS;
const SCHEME = process.env.NEXTEDA_SCHEME === "dark" ? "dark" : "light";
async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.emulateMedia({ colorScheme: SCHEME });
  await page.screenshot({ path: join(SHOTS, `${name}-${SCHEME}.png`) });
}

/** 系统的选文件夹对话框 Playwright 点不到：换成直接返回给定目录 */
const pickNext = (app: ElectronApplication, dir: string) =>
  app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({
      canceled: false,
      filePaths: [picked],
    })) as unknown as typeof dialog.showOpenDialog;
  }, dir);

const boards = (page: Page) => page.getByRole("region", { name: "我的板子" });
const tile = (page: Page, dir: string) =>
  boards(page)
    .getByRole("listitem")
    .filter({ hasText: basename(dir) });
const projectButton = (page: Page) => page.getByRole("banner").getByRole("button", { name: /已信任|只读/ });
const heading = (page: Page) =>
  page.getByRole("heading", { name: /想做什么，直接说|接着做，还是开一块新的？/ });
const logo = (page: Page) => page.getByRole("button", { name: "NextEDA 首页" });

test("首页：板子能点开、信任跟着目录走；目录没了说清楚并能移除；对话开始后离开首页", async () => {
  const first = folder("温湿度小板");
  const second = folder("降压板");
  const { app, page } = await launch();

  // 一块都没有：只有一句话和输入框
  await expect(heading(page)).toHaveText("想做什么，直接说");
  await expect(boards(page)).toHaveCount(0);
  // 首页上只有一个打开按钮
  await expect(page.getByRole("button", { name: "打开项目文件夹" })).toHaveCount(1);

  // 打到一半的话，换项目、重启助手进程都还在
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await field.fill("做一块小板");

  await pickNext(app, first);
  await page.getByRole("button", { name: "打开项目文件夹" }).click();
  await expect(heading(page)).toHaveText("接着做，还是开一块新的？");
  await expect(tile(page, first)).toContainText("现在打开着");
  await expect(tile(page, first)).toContainText("还没有图");
  await expect(tile(page, first).getByRole("button")).toHaveCount(0);
  await expect(projectButton(page)).toContainText("只读");
  await expect(field).toHaveValue("做一块小板");

  // 信任第一个，再开第二个
  await projectButton(page).click();
  await page.getByRole("button", { name: "信任此项目" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "信任" }).click();
  await expect(projectButton(page)).toContainText("已信任");
  await page.keyboard.press("Escape");
  await pickNext(app, second);
  await projectButton(page).click();
  await page.getByRole("button", { name: "换一个项目文件夹", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(tile(page, second)).toContainText("现在打开着");
  await expect(tile(page, first)).toContainText(/还没聊过 · 今天 \d\d:\d\d/);
  await expect(projectButton(page)).toContainText("只读");

  // 键盘点开第一个：以前确认过信任，还是信任的；点回第二个仍是只读
  await tile(page, first).getByRole("button").focus();
  await page.keyboard.press("Enter");
  await expect(projectButton(page)).toContainText("温湿度小板");
  await expect(projectButton(page)).toContainText("已信任");
  await tile(page, second).getByRole("button").click();
  await expect(projectButton(page)).toContainText("降压板");
  await expect(projectButton(page)).toContainText("只读");

  // 渲染层只能开记过的目录
  const stranger = await page.evaluate(
    (dir) =>
      (
        globalThis as unknown as { nexteda: { project: { openRecent(d: string): Promise<{ ok: boolean }> } } }
      ).nexteda.project.openRecent(dir),
    folder("没打开过"),
  );
  expect(stranger.ok).toBe(false);

  // 在只读的第二个里说一句话：离开首页
  await expect(page.getByRole("button", { name: "发送" })).toBeEnabled();
  await field.press("Enter");
  await expect(page.getByRole("log")).toContainText("收到：做一块小板");
  await expect(heading(page)).toHaveCount(0);
  await expect(boards(page)).toHaveCount(0);
  // The renderer reports the status without waiting for the write: close only once it is on disk.
  await expect
    .poll(() => {
      const saved = JSON.parse(readFileSync(join(root, "userData", "project.json"), "utf8")) as {
        recent?: { dir: string; status: string }[];
      };
      return saved.recent?.find((r) => r.dir === second)?.status;
    })
    .toBe("answered");
  await app.close();

  // 重开：记着上次的状态；第一个目录没了
  await rm(first, { recursive: true, force: true });
  const again = await launch();
  await expect(tile(again.page, second)).toContainText("现在打开着 · 聊过，没有等你的事");
  await expect(tile(again.page, first)).toContainText("文件夹不在了");
  await tile(again.page, first).getByRole("button", { name: "从首页移除 温湿度小板" }).click();
  await expect(boards(again.page).getByRole("listitem")).toHaveCount(1);
  await again.app.close();

  const third = await launch();
  await expect(boards(third.page).getByRole("listitem")).toHaveCount(1);
  await third.app.close();
});

test("我的板子：画过的按同一比例摆，点 NextEDA 随时能来，回去时对话还停在原处", async () => {
  const [sensor, buck, gone] = [folder("温湿度小板"), folder("12V 转 5V 降压"), folder("USB 转串口")];
  const drawn = folder("电平转换");
  // 用例 1 的真实生产文件画的正面；第二块大一倍
  const top = await drawnBoard("board-top.svg");
  const twice = top.replace('width="50.8mm" height="34.036mm"', 'width="101.6mm" height="68.072mm"');
  const store = new ProjectStore(folder("userData"));
  const keep = (dir: string, svg: string) =>
    keepBoard(store.boardFile(dir), { drawing: { top: svg, maskColorChosen: false }, sources: new Map() });
  for (const dir of [gone, drawn, sensor, buck]) await store.open(dir);
  const sheet = Buffer.from(realSheet()).toString("base64");
  keepSheet(store.sheetFile(drawn), {
    sheet: { image: { name: "after.svg", mime: "image/svg+xml", data: sheet } },
    sources: new Map(),
  });
  keep(sensor, top);
  keep(buck, twice);
  await rm(gone, { recursive: true, force: true });

  const { page } = await launch();
  const picture = (dir: string) => tile(page, dir).locator("img");
  await expect(picture(sensor)).toBeVisible();
  const widths = () =>
    Promise.all([sensor, buck].map(async (dir) => (await picture(dir).boundingBox()) as { width: number }));
  const [small, big] = (await widths()) as [{ width: number }, { width: number }];
  expect(big.width / small.width).toBeCloseTo(2, 1);
  await expect(boards(page)).toContainText("20 mm");
  // 图真的画出来了，不是一个裂开的框
  expect(
    await picture(sensor).evaluate((img) => (img as unknown as { naturalWidth: number }).naturalWidth),
  ).toBe(192);
  // 只有原理图的摆图纸，不参加比大小
  const paper = (await picture(drawn).boundingBox()) as { width: number; height: number };
  expect(paper.width / paper.height).toBeGreaterThan(1.2);
  expect(paper.height).toBeGreaterThan(150);
  await expect(tile(page, gone)).toContainText("文件夹不在了");
  await expect(tile(page, gone).getByRole("button")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "回到对话" })).toHaveCount(0);
  await shot(page, "home-boards");

  // 聊到能滚动，往上翻一点，去首页再回来
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await expect(field).toHaveAttribute("placeholder", /12V 转 5V 降压/);
  const log = page.getByRole("log");
  // 助手还在启动时发不出去
  await expect(page.getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  for (let i = 0; i < 8; i++) {
    await field.fill(`第 ${i} 句\n二\n三\n四\n五\n六`);
    await field.press("Enter");
    await expect(log).toContainText(`收到：第 ${i} 句`);
    await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  }
  await expect(boards(page)).toHaveCount(0);
  const scroller = log.locator("..");
  const scrolled = () => scroller.evaluate((el) => (el as unknown as { scrollTop: number }).scrollTop);
  await scroller.hover();
  await page.mouse.wheel(0, -300);
  await expect.poll(scrolled).toBeLessThan(
    await scroller.evaluate((el) => {
      const { scrollHeight, clientHeight } = el as unknown as { scrollHeight: number; clientHeight: number };
      return scrollHeight - clientHeight - 200;
    }),
  );
  const before = await scrolled();
  await logo(page).click();
  await expect(tile(page, buck)).toContainText("现在打开着");
  await expect(logo(page)).toHaveAttribute("aria-current", "page");
  await page.getByRole("button", { name: "回到对话" }).click();
  await expect(boards(page)).toHaveCount(0);
  expect(Math.abs((await scrolled()) - before)).toBeLessThan(2);
  await expect(field).toBeFocused();

  // 再去首页：图一上来就在，不先空一下再排开。点下去就查
  const atOnce = await logo(page).evaluate(async (button) => {
    (button as unknown as { click(): void }).click();
    // 界面在这一个微任务里画出来；主进程读文件的回答最快也在下一轮
    await Promise.resolve();
    const { document } = globalThis as unknown as {
      document: { querySelectorAll(selector: string): { length: number } };
    };
    return document.querySelectorAll('section[aria-label="我的板子"] img').length;
  });
  expect(atOnce).toBe(3);
  await page.getByRole("button", { name: "回到对话" }).click();

  // 点打开着的那块也是回去；在首页说一句话，直接看到回答
  await logo(page).click();
  await tile(page, buck).getByRole("button").click();
  await expect(boards(page)).toHaveCount(0);
  await logo(page).click();
  await field.fill("从首页说的");
  await field.press("Enter");
  await expect(boards(page)).toHaveCount(0);
  await expect(log).toContainText("收到：从首页说的");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);

  // 在做着的时候回首页：写「正在做」，不写「上次没做完」；停下了跟着变
  await field.fill("慢慢数");
  await field.press("Enter");
  await expect(log).toContainText("字字");
  await logo(page).click();
  await expect(tile(page, buck)).toContainText("现在打开着 · 正在做");
  await page.getByRole("button", { name: "停止" }).click();
  await expect(tile(page, buck)).toContainText("现在打开着 · 上次停下了");

  // 插件页开着也能直接去首页；点别的一块就是换过去
  await page.getByRole("banner").getByRole("button", { name: "插件" }).click();
  await logo(page).click();
  await tile(page, sensor).getByRole("button").click();
  await expect(projectButton(page)).toContainText("温湿度小板");
});

test("在上一个项目里往上翻过：换到下一个项目，对话还是从最后一句看起", async () => {
  const [one, two] = [folder("第一块"), folder("第二块")];
  const store = new ProjectStore(folder("userData"));
  // 信任过的项目才存对话
  for (const dir of [two, one]) {
    await store.open(dir);
    await store.setTrusted(true);
  }
  const { page } = await launch();
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  const log = page.getByRole("log");
  const scroller = log.locator("..");
  /** 离最后一句还有多远 */
  const above = () =>
    scroller.evaluate((el) => {
      const { scrollTop, scrollHeight, clientHeight } = el as unknown as {
        scrollTop: number;
        scrollHeight: number;
        clientHeight: number;
      };
      return scrollHeight - clientHeight - scrollTop;
    });
  const talk = async (name: string) => {
    await expect(page.getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
    for (let i = 0; i < 8; i++) {
      await field.fill(`${name}第 ${i} 句\n二\n三\n四\n五\n六`);
      await field.press("Enter");
      await expect(log).toContainText(`收到：${name}第 ${i} 句`);
      await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
    }
  };
  await talk("甲");
  await logo(page).click();
  await tile(page, two).getByRole("button").click();
  await expect(projectButton(page)).toContainText("第二块");
  await talk("乙");
  await scroller.hover();
  await page.mouse.wheel(0, -600);
  await expect.poll(above).toBeGreaterThan(200);
  await logo(page).click();
  await tile(page, one).getByRole("button").click();
  await expect(log).toContainText("收到：甲第 7 句");
  await expect.poll(above).toBeLessThan(2);
});
