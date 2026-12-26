import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import { startGateway } from "./gateway";
import { dropUserData, launchApp } from "./launch";

let userData: string;
test.beforeEach(() => {
  userData = mkdtempSync(join(tmpdir(), "nexteda-nohost-ud-"));
});
test.afterEach(() => dropUserData(userData));

// 宿主起不来时不能拖垮聊天，也不能因此放开本机命令：状态显示失败，退回只读。不需要真宿主，所以不跳过。
test("宿主连不上：聊天照常，状态说失败，信任过的项目也退回只读", async () => {
  const gateway = await startGateway();
  const project = mkdtempSync(join(tmpdir(), "nexteda-nohost-"));
  mkdirSync(join(project, "hardware"), { recursive: true });
  writeFileSync(join(project, "project.md"), "# x\n");
  // 假的「宿主」：node 把 `mcp` 当脚本名，找不到就立刻退出，MCP 握手永远等不到
  const app = await launchApp(userData, {
    ...process.env,
    ANTHROPIC_API_KEY: "sk-ant-e2e-nohost-0123456789",
    NEXTEDA_BASE_URL: gateway.url,
    NEXTEDA_PROJECT_DIR: project,
    NEXTEDA_TRUST: "1",
    NEXTEDA_HOST_BIN: process.execPath,
  });
  const page = await app.firstWindow();
  const pane = page.getByRole("region", { name: "和 NextEDA 团队对话" });
  await expect(pane.getByRole("status", { name: "助手状态" })).toHaveText("助手就绪", { timeout: 20_000 });
  await expect(page.getByRole("banner").getByRole("status")).toContainText("项目连接失败");

  await page.getByRole("textbox", { name: "给 NextEDA 的话" }).fill("你好");
  await page.keyboard.press("Enter");
  await expect(pane.getByRole("log")).toContainText("收到：你好");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0); // 上一轮收尾了才发得出去
  // 本机命令仍是关的：宿主没了，球权和写保护都没了
  await page
    .getByRole("textbox", { name: "给 NextEDA 的话" })
    .fill(`工具 exec_project_command {"command":"echo hi"}`);
  await page.keyboard.press("Enter");
  await expect(pane.getByRole("log")).toContainText("工具结果：");
  await expect(pane.getByRole("log")).toContainText("运行命令：echo hi");
  await expect(pane.getByRole("log")).toContainText("已拦截：");
  await app.close();
  await gateway.close();
  await rm(project, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});
