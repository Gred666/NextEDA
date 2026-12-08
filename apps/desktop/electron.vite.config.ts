import react from "@vitejs/plugin-react";
import { defineConfig } from "electron-vite";
import type { Plugin } from "vite";

// 只给打包产物加 CSP：开发时 Vite 要注入内联的热更新脚本，严格 CSP 会挡住它
const CSP =
  "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; " +
  "font-src 'self'; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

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

export default defineConfig({
  main: {
    build: {
      // mock 核心是单独的子进程入口，和主进程一起打进 out/main/
      rolldownOptions: { input: { index: "src/main/index.ts", "mock-core": "src/mock-core/index.mts" } },
    },
  },
  preload: {},
  renderer: { plugins: [react(), cspOnBuild()] },
});
