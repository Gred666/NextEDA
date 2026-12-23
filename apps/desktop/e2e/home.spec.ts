import { mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";

// 首页和「最近的项目」（#331 第 2 步）。不需要宿主程序：宿主指到一个不存在的地方，只验首页自己的事。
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
  const app = await electron.launch({
    args: [".", `--user-data-dir=${folder("userData")}`, "--force-device-scale-factor=1"],
    cwd: join(__dirname, ".."),
    env,
  });
  apps.add(app);
  return { app, page: await app.firstWindow() };
}

/** 系统的选文件夹对话框 Playwright 点不到：换成直接返回给定目录 */
const pickNext = (app: ElectronApplication, dir: string) =>
  app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({
      canceled: false,
      filePaths: [picked],
    })) as unknown as typeof dialog.showOpenDialog;
  }, dir);

const recent = (page: Page) => page.getByRole("region", { name: "最近的项目" });
const row = (page: Page, dir: string) =>
  recent(page)
    .getByRole("listitem")
    .filter({ hasText: basename(dir) });
const projectButton = (page: Page) => page.getByRole("banner").getByRole("button", { name: /已信任|只读/ });
const heading = (page: Page) => page.getByRole("heading", { name: "想做一块什么板子？" });

test("首页：最近的项目能点开、信任跟着目录走；目录没了说清楚并能移除；对话开始后离开首页", async () => {
  const first = folder("温湿度小板");
  const second = folder("降压板");
  const { app, page } = await launch();

  await expect(heading(page)).toBeVisible();
  await expect(recent(page)).toContainText("还没有打开过项目。");
  // 首页上只有一个打开按钮
  await expect(page.getByRole("button", { name: "打开项目文件夹" })).toHaveCount(1);

  // 打到一半的话，换项目、重启助手进程都还在
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await field.fill("做一块小板");

  await pickNext(app, first);
  await recent(page).getByRole("button", { name: "打开项目文件夹" }).click();
  await expect(row(page, first)).toContainText("现在打开着");
  await expect(row(page, first).getByRole("button")).toHaveCount(0);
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
  await expect(row(page, second)).toContainText("现在打开着");
  await expect(projectButton(page)).toContainText("只读");

  // 键盘点开第一个：以前确认过信任，还是信任的；点回第二个仍是只读
  await row(page, first).getByRole("button").focus();
  await page.keyboard.press("Enter");
  await expect(projectButton(page)).toContainText("温湿度小板");
  await expect(projectButton(page)).toContainText("已信任");
  await row(page, second).getByRole("button").click();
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
  await expect(recent(page)).toHaveCount(0);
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
  await expect(row(again.page, second)).toContainText("现在打开着 · 聊过，没有等你的事");
  await expect(row(again.page, second)).toContainText("今天");
  await expect(row(again.page, first)).toContainText("文件夹不在了");
  await row(again.page, first).getByRole("button", { name: "从最近的项目里移除 温湿度小板" }).click();
  await expect(recent(again.page).getByRole("listitem")).toHaveCount(1);
  await again.app.close();

  const third = await launch();
  await expect(recent(third.page).getByRole("listitem")).toHaveCount(1);
  await third.app.close();
});

test("首页走线：减少动态效果时不动", async () => {
  const { page } = await launch();
  await expect(heading(page)).toBeVisible();
  const animations = () =>
    page.evaluate(() => {
      const d = (globalThis as unknown as { document: { getAnimations(): { animationName?: string }[] } })
        .document;
      return d.getAnimations().filter((a) => a.animationName !== undefined).length;
    });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.reload();
  await expect(heading(page)).toBeVisible();
  expect(await animations()).toBe(0);
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.reload();
  await expect.poll(animations).toBeGreaterThan(0);
});
