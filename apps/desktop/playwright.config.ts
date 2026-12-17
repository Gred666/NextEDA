import { defineConfig } from "@playwright/test";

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
