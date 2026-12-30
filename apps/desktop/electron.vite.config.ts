import { resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig } from "electron-vite";
import type { Plugin } from "vite";

// 只给打包产物加 CSP：开发时 Vite 要注入内联的热更新脚本，严格 CSP 会挡住它
const CSP =
  "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; " +
  "font-src 'self'; frame-src nexteda-page:; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

function cspOnBuild(): Plugin {
  return {
    name: "nexteda-csp",
    apply: "build",
    transformIndexHtml: () => [
      {
        tag: "meta",
        attrs: { "http-equiv": "Content-Security-Policy", content: CSP },
        injectTo: "head-prepend",
      },
    ],
  };
}

// 主进程构建三个入口：窗口（index）、Agent Worker（agent-worker）和它起的脚本沙箱线程（script-worker）。Worker 把 packages/agent-runtime 连同官方 SDK
// 打进自己这一个文件：安装包里只带 out/**，不用处理 pnpm 的 node_modules 链接。运行时包直接用源码（JIT 内部包），
// 不依赖它的 dist，也就没有构建顺序（docs/桌面端.md「打包」）
export default defineConfig({
  main: {
    resolve: {
      alias: { "@nexteda/agent-runtime": resolve(__dirname, "../../packages/agent-runtime/src/index.ts") },
    },
    build: {
      rollupOptions: {
        input: {
          index: resolve(__dirname, "src/main/index.ts"),
          "agent-worker": resolve(__dirname, "src/worker/agent-worker.ts"),
          // 批量脚本的沙箱线程：运行时按文件名从自己旁边起它
          "script-worker": resolve(__dirname, "../../packages/agent-runtime/src/script-worker.ts"),
        },
        // 两个入口共用的小模块单独成块。不分出来的话，共用模块落进 agent-worker.js，窗口入口就得 require 它，
        // 主进程启动时把 4 MB 的 Worker 包连同整个运行时都加载一遍
        output: {
          codeSplitting: { groups: [{ name: "shared", test: /src[\\/](shared|main[\\/]guard)/ }] },
        },
      },
    },
  },
  preload: {},
  renderer: { plugins: [react(), cspOnBuild()] },
});
