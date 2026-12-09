import { defineConfig } from "@playwright/test";

// 一次只开一个窗口：输入法组字的 e2e 依赖窗口焦点，多个 Electron 窗口并行时焦点被抢走，组字文字被提交（session-ui.spec.ts，
// 见 docs/PITFALLS/desktop.md）。16 条从并行的 16 s 变成 30 s
export default defineConfig({ testDir: "e2e", timeout: 30_000, reporter: "list", workers: 1 });
