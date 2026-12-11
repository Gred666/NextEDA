import { join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";

// 真窗口里用 --core=mock 走四个剧本：渲染层经预加载、主进程拉起打包出的 mock 核心
let app: ElectronApplication;
let page: Page;
const errors: string[] = [];

test.beforeEach(async () => {
  app = await electron.launch({ args: [".", "--core=mock"], cwd: join(__dirname, "..") });
  page = await app.firstWindow();
  errors.length = 0;
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
});

test.afterEach(async () => {
  expect(errors).toEqual([]);
  await app.close();
});

const log = () => page.getByRole("log", { name: "对话" });
const approval = () => log().getByRole("region", { name: "审批" });

async function say(text: string): Promise<void> {
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await field.fill(text);
  await field.press("Enter");
  await expect(field).toHaveValue("");
  await expect(log().getByText(text, { exact: true })).toBeVisible();
}

test("正常：流式出方案，同意后完成，可以接着发下一轮", async () => {
  await say("给 R1 加上 10 kΩ 标注");
  await expect(log().getByText("R1 的阻值标注现在是 1 kΩ，和你要的不一样。")).toBeVisible();
  await expect(approval()).toContainText("R1 的阻值标注从 1 kΩ 改为 10 kΩ");
  await approval().getByRole("button", { name: "同意" }).click();
  await expect(approval()).toContainText("你同意了");
  await expect(log().getByText("已更新 R1 的阻值标注。")).toBeVisible();
  await expect(log().getByText("已完成")).toBeVisible();
  await say("再改回 1 kΩ");
  await expect(approval()).toHaveCount(2);
  // 第二轮从改后的值出发，提议和请求对得上
  await expect(approval().last()).toContainText("R1 的阻值标注从 10 kΩ 改为 1 kΩ");
  await approval().last().getByRole("button", { name: "同意" }).click();
  await expect(log().getByText("已完成")).toHaveCount(2);
});

test("审批被拒：以「已拒绝」结束，没有结果条目", async () => {
  await say("给 R1 加上 10 kΩ 标注");
  await approval().getByRole("button", { name: "拒绝" }).click();
  await expect(log().getByText("已拒绝，没有改动")).toBeVisible();
  await expect(log().getByText("已更新 R1 的阻值标注。")).toHaveCount(0);
});

test("出错：显示错误码和原因，没输出完的条目标出来", async () => {
  await say("这次让它出错");
  await expect(log().getByText("出错（1004）：模型服务连接中断")).toBeVisible();
  await expect(log().getByText("没输出完")).toBeVisible();
});

test("中途取消：流式时点取消，以「已取消」结束，审批不出现", async () => {
  // mock 的「卡」剧本把条目流出一半后停 60 s：取消一定落在流式当中，不和 0.4 s 的流式时间抢时机
  await say("卡住时取消：给 R1 加上 10 kΩ 标注");
  await expect(log().getByText("正在读取 R1 所在的原理图页")).toBeVisible();
  await page.getByRole("button", { name: "取消" }).click();
  await expect(log().getByText("已取消")).toBeVisible();
  await expect(approval()).toHaveCount(0);
  await expect(log().getByText("没输出完")).toBeVisible();
});

test("等核心：超过 200 ms 才淡入「正在处理」，超过 5 s 写出已等几秒，条目一到就收起", async () => {
  // mock 的「慢」剧本停 6 s 才出第一个条目
  await say("慢一点给 R1 加上 10 kΩ 标注");
  const waiting = log().getByText(/处理/);
  await expect(waiting).toHaveText("正在处理");
  await expect(waiting).toHaveCSS("opacity", "1");
  await expect(waiting).toHaveText(/^还在处理，已等 [5-9] 秒$/, { timeout: 8_000 });
  await expect(approval().getByRole("button", { name: "同意" })).toBeVisible({ timeout: 5_000 });
  await expect(waiting).toHaveCount(0);
});

test("输入法组字时的回车不发送，上屏后回车才发", async () => {
  const cdp = await page.context().newCDPSession(page);
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  // 只给 DOM 焦点，不点击：点击会把窗口激活成系统前台，之后别的窗口一抢焦点，Windows 就把组字提交掉（「gai改 R1」），
  // 测试就跟桌面上别的程序赛跑了（见 docs/PITFALLS/desktop.md）。不激活窗口，组字和回车的判断照样走一遍
  await field.focus();
  // 照 Chromium 输入法的顺序：组字中按回车（keydown 带 isComposing），再上屏
  await cdp.send("Input.imeSetComposition", { text: "gai", selectionStart: 3, selectionEnd: 3 });
  for (const type of ["keyDown", "keyUp"] as const) {
    await cdp.send("Input.dispatchKeyEvent", {
      type,
      key: "Enter",
      code: "Enter",
      windowsVirtualKeyCode: 13,
    });
  }
  // 误发的话，开线程加发轮次在几十毫秒内就会出现在对话里
  await page.waitForTimeout(500);
  await expect(log().locator("section")).toHaveCount(0);
  await cdp.send("Input.insertText", { text: "改 R1" });
  await expect(field).toHaveValue("改 R1");
  await field.press("Enter");
  await expect(log().getByText("改 R1", { exact: true })).toBeVisible();
});

test("核心崩溃：这一轮和标题栏都显示断开，再发一条重新连上", async () => {
  await say("让核心崩溃");
  await expect(log().getByText("核心意外退出")).toBeVisible();
  await expect(page.getByRole("status")).toHaveText("核心意外退出");
  await expect(page.getByText("核心已断开，再发一条会重新连接并开新对话")).toBeVisible();
  await say("给 R1 加上 10 kΩ 标注");
  await expect(approval()).toBeVisible();
  await expect(page.getByRole("status")).toHaveText("核心 mock-core 0.1.0");
});
