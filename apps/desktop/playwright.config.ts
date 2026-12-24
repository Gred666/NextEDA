import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { defineConfig } from "@playwright/test";

// 宿主把只读项目的授权记录放在 `%LOCALAPPDATA%\NextEDA`：测试不能写进用户真实的目录（docs/PITFALLS/desktop.md）。
// 这里改掉的环境变量被每个启动的应用继承
process.env.LOCALAPPDATA = mkdtempSync(join(tmpdir(), "nexteda-e2e-localappdata-"));

// 窗口放在屏幕外：跑测试的人往往正用着这台电脑，一条用例开一个窗口会一直闪、抢焦点。动画和截图照常，要看窗口就设 0
process.env.NEXTEDA_OFFSCREEN_WINDOW ??= "1";

// 直接说话会建新项目：测试里建在临时目录，不碰跑测试的人的「文档」
process.env.NEXTEDA_PROJECTS_ROOT = mkdtempSync(join(tmpdir(), "nexteda-e2e-projects-"));

// 一次只开一个窗口：输入法组字的 e2e 依赖窗口焦点，多个 Electron 窗口并行时焦点被抢走，组字文字被提交（session-ui.spec.ts，
// 见 docs/PITFALLS/desktop.md）。16 条从并行的 16 s 变成 30 s
// expect 的等待比默认的 5 s 长：CI 的 Windows 上冷启动宿主、Defender 扫描新程序要好几秒（host.spec.ts 在 PR #274 的 CI 上因此失败过）
export default defineConfig({
  testDir: "e2e",
  timeout: 30_000,
  expect: { timeout: 15_000 },
  reporter: "list",
  workers: 1,
});
