import { resolve } from "node:path";
import { defineConfig } from "vitest/config";

export default defineConfig({
  // 和 electron.vite.config.ts 一样把运行时当源码用（JIT 内部包），测试里才能真的调它的编码函数
  resolve: {
    alias: { "@nexteda/agent-runtime": resolve(__dirname, "../../packages/agent-runtime/src/index.ts") },
  },
  test: { include: ["src/**/*.test.ts"], environment: "node" },
});
