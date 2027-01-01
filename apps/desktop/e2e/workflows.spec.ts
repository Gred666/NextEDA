import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, type Page, test } from "@playwright/test";
import { type Gateway, startGateway } from "./gateway";
import { dropUserData, launchApp } from "./launch";

// 流程页：看过、同意、填好、跑起来、停下、退回、跑完。进程和端口那一层在 agent-worker.spec.ts
const SHOTS = process.env.NEXTEDA_SCREENSHOTS;
const SCHEME = process.env.NEXTEDA_SCHEME === "dark" ? "dark" : "light";
let gateway: Gateway;
let projectDir: string;
let userData: string;
/** 画图那一步这一次要不要慢慢来，好在它做到一半时停下 */
let slow: boolean;

test.beforeEach(async () => {
  slow = false;
  // 慢的时候不给剧本：假网关见到「慢」字就一个字一个字地回，要二十多秒
  gateway = await startGateway((said) =>
    said.includes("慢慢画") && !slow ? { say: "画好了。" } : undefined,
  );
  projectDir = mkdtempSync(join(tmpdir(), "nexteda-desktop-e2e-"));
  userData = mkdtempSync(join(tmpdir(), "nexteda-desktop-e2e-ud-"));
  mkdirSync(join(projectDir, ".nexteda", "workflows"), { recursive: true });
  workflow(
    "draw",
    `name: 画完先问
description: 画一版，你看过再交
inputs:
  board: { label: 画哪块板 }
steps:
  draw: { label: 画一版, role: lead, do: "慢慢画 {{board}}" }
  ok: { label: 看一眼, confirm: 可以交了吗？, needs: draw, redo: { step: draw, times: 1 } }
  ship: { label: 交出去, role: lead, do: 交, needs: ok }
`,
  );
});
test.afterEach(async () => {
  await dropUserData(userData);
  await gateway.close();
  rmSync(projectDir, { recursive: true, force: true });
});

const workflow = (id: string, text: string) =>
  writeFileSync(join(projectDir, ".nexteda", "workflows", `${id}.yaml`), text);

/** 打开应用、打开项目、翻到流程页；第一次要信任，以后它记着 */
async function launch(first = true) {
  const app = await launchApp(userData, {
    ...process.env,
    ANTHROPIC_API_KEY: "sk-ant-e2e-secret-0123456789",
    NEXTEDA_BASE_URL: gateway.url,
    NEXTEDA_PROJECT_DIR: undefined,
  });
  const page = await app.firstWindow();
  if (SHOTS) await page.emulateMedia({ colorScheme: SCHEME });
  // 系统的选文件夹对话框 Playwright 点不到：换成直接返回测试项目
  await app.evaluate(({ dialog }, dir) => {
    dialog.showOpenDialog = (async () => ({
      canceled: false,
      filePaths: [dir],
    })) as unknown as typeof dialog.showOpenDialog;
  }, projectDir);
  const banner = page.getByRole("banner");
  await press(page, "打开项目文件夹");
  const project = banner.getByRole("button", { name: /已信任|只读/ });
  if (first) {
    await project.click();
    await press(page, "信任此项目");
    await page.getByRole("dialog").getByRole("button", { name: "信任", exact: true }).click();
  }
  await expect(project).toContainText("已信任");
  await expect(talk(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await banner.getByRole("button", { name: "流程", exact: true }).click();
  return { app, page };
}
const shot = (page: Page, name: string) =>
  SHOTS ? page.screenshot({ path: join(SHOTS, `${name}-${SCHEME}.png`) }) : Promise.resolve(undefined);
const talk = (page: Page) => page.getByRole("region", { name: "和 NextEDA 团队对话" });
const box = (page: Page) => page.getByRole("textbox", { name: "给 NextEDA 的话" });
const flows = (page: Page) => page.getByRole("tabpanel", { name: "流程" });
const press = (page: Page, name: string) => page.getByRole("button", { name, exact: true }).click();

/** 看过、同意、填好、开始 */
async function start(page: Page) {
  await press(page, "先看看「画完先问」");
  await press(page, "同意");
  await page.getByRole("textbox", { name: "画哪块板" }).fill("SHT40 小板");
  await press(page, "开始跑");
}

test("先看过再跑；跑着时不能说话，停下就能；退回带着意见重做，同意了才跑完", async () => {
  const { app, page } = await launch();
  await expect(flows(page)).toContainText("跟着项目来的，你还没看过");
  await shot(page, "flow-list");
  await press(page, "先看看「画完先问」");
  await expect(page.getByRole("button", { name: "开始跑" })).toHaveCount(0);
  await shot(page, "flow-consent");
  await press(page, "回到流程列表");
  await box(page).fill("写了一半的话");

  slow = true;
  await start(page);
  const draw = flows(page).getByRole("button", { name: /^画一版/ });
  await expect(draw).toContainText("正在做");
  await shot(page, "flow-running");
  // 跑着时：不能说话，写了一半的还在，左下角说为什么
  await expect(talk(page).getByRole("status", { name: "助手状态" })).toHaveText("流程在跑，停一下才能说话");
  await box(page).press("Enter");
  await box(page).pressSequentially("再写");
  await expect(box(page)).toHaveValue("写了一半的话");
  await press(page, "停一下流程");
  await expect(flows(page).getByRole("status")).toContainText("你停下了");
  await expect(draw).toContainText("停了，接着跑时重做");

  await box(page).fill("在吗");
  await box(page).press("Enter");
  await expect(talk(page).getByRole("log")).toContainText("收到：在吗");

  slow = false;
  await press(page, "接着跑");
  const asking = page.getByRole("region", { name: "看一眼" });
  await expect(asking).toContainText("可以交了吗？");
  await shot(page, "flow-asking");
  await asking.getByRole("textbox").fill("丝印太小");
  await asking.getByRole("button", { name: "退回修改" }).click();
  await expect(asking).toContainText("不能再退回了");
  expect(JSON.stringify(gateway.requests.at(-1)?.body.messages)).toContain("丝印太小");

  // 对话里点一步，右边翻到那一步
  await page.getByRole("tab", { name: "检查" }).click();
  await talk(page)
    .getByRole("button", { name: /^画一版/ })
    .click();
  await expect(flows(page).getByRole("complementary")).toContainText("慢慢画 SHT40 小板");
  await shot(page, "flow-step");
  await press(page, "关上");
  await expect(flows(page).getByRole("complementary")).toHaveCount(0);

  // 刚答完上一张卡的 0.6 秒里点的不算：防连点把这一张也答掉
  await page.waitForTimeout(600);
  await asking.getByRole("button", { name: "同意，往下走" }).click();
  await expect(flows(page).getByRole("status")).toContainText("跑完了");
  await expect(talk(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await shot(page, "flow-done");
  await app.close();
});

test("关掉应用再打开：从没跑完的里接着看，做过的不重做", async () => {
  const first = await launch();
  await start(first.page);
  await expect(first.page.getByRole("region", { name: "看一眼" })).toBeVisible();
  await first.app.close();
  const before = gateway.requests.length;

  const { app, page } = await launch(false);
  await expect(flows(page)).toContainText("没跑完的");
  await press(page, "接着看");
  const asking = page.getByRole("region", { name: "看一眼" });
  await expect(flows(page).getByRole("button", { name: /^画一版/ })).toContainText("已完成");
  await asking.getByRole("button", { name: "同意，往下走" }).click();
  await expect(flows(page).getByRole("status")).toContainText("跑完了");
  const asked = gateway.requests.slice(before).map((r) => JSON.stringify(r.body.messages.at(-1)));
  expect(asked.filter((said) => said.includes("慢慢画"))).toEqual([]);
  await press(page, "回到流程列表");
  await expect(flows(page)).not.toContainText("没跑完的");
  await app.close();
});

test("写错的流程：列表里说第几行，改好再看就能跑", async () => {
  workflow("draw", "name: 画完先问\ndescription: x\nsteps:\n  draw: { role: lead, do: 画, needs: nope }\n");
  const { app, page } = await launch();
  await expect(flows(page)).toContainText(/第 4 行.*nope/);
  // 读不出名字，先叫文件名
  await press(page, "先看看「draw」");
  await expect(flows(page)).toContainText("改好才能跑");
  await shot(page, "flow-broken");
  workflow("draw", "name: 画完先问\ndescription: x\nsteps:\n  draw: { role: lead, do: 画 }\n");
  // 从编辑器切回来，窗口重新得到焦点
  await page.evaluate(() => (globalThis as unknown as EventTarget).dispatchEvent(new Event("focus")));
  await press(page, "同意");
  await press(page, "开始跑");
  await expect(flows(page).getByRole("status")).toContainText("跑完了");
  await app.close();
});

test("连点两下只算一下；用键盘时焦点不丢；不跑了就不再问", async () => {
  const { app, page } = await launch();
  const focused = page.locator(":focus");
  const status = flows(page).getByRole("status").first();
  await box(page).fill("写了一半的话");
  await page.getByRole("button", { name: "先看看「画完先问」" }).press("Enter");
  await expect(focused).toHaveText("画完先问");
  await page.getByRole("button", { name: "同意" }).press("Enter");
  await expect(focused).toHaveText("画完先问");
  await page.getByRole("textbox", { name: "画哪块板" }).fill("SHT40 小板");
  slow = true;
  await page.getByRole("textbox", { name: "画哪块板" }).press("Enter");
  await expect(status).toContainText("正在做");
  await expect(focused).toHaveText("画完先问");

  // 「停一下」按完，同一个地方就是「接着跑」，输入框旁边的是「发送」
  await flows(page).getByRole("button", { name: "停一下" }).dblclick({ delay: 100 });
  await page.waitForTimeout(600);
  await expect(status).toContainText("你停下了");
  await press(page, "接着跑");
  await expect(status).toContainText("正在做");
  await page.getByRole("button", { name: "停一下流程" }).dblclick({ delay: 100 });
  await page.waitForTimeout(600);
  await expect(status).toContainText("你停下了");
  await expect(box(page)).toHaveValue("写了一半的话");
  expect(JSON.stringify(gateway.requests.map((r) => r.body))).not.toContain("写了一半的话");

  slow = false;
  await page.getByRole("button", { name: "接着跑", exact: true }).press("Enter");
  const asking = page.getByRole("region", { name: "看一眼" });
  await asking.getByRole("button", { name: "不跑了", exact: true }).press("Enter");
  await page.getByRole("button", { name: "先留着" }).press("Enter");
  await expect(focused).toHaveText("不跑了");
  await focused.press("Enter");
  await page.getByRole("dialog").getByRole("button", { name: "不跑了" }).press("Enter");
  await expect(asking).toHaveCount(0);
  await expect(status).toHaveText("不跑了");
  await expect(talk(page).getByRole("log")).toContainText("看一眼没有决定");
  await expect(box(page)).toBeFocused();
  await app.close();
});
