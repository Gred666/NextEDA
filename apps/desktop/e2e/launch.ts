import { rm } from "node:fs/promises";
import { join } from "node:path";
import { type ElectronApplication, _electron as electron } from "@playwright/test";

const launched = new Set<ElectronApplication>();

/**
 * 启动构建好的应用。`userData` 必须由用例给一个自己的临时目录：不给的话 Electron 用的是开发机上真实的设置和密钥
 * （docs/PITFALLS/desktop.md）。所以用例不能直接用 `_electron`，`biome.json` 会拦。
 */
export async function launchApp(
  userData: string,
  env: Record<string, string | undefined>,
  args: string[] = [],
): Promise<ElectronApplication> {
  const app = await electron.launch({
    args: [".", `--user-data-dir=${userData}`, ...args],
    cwd: join(__dirname, ".."),
    env: env as Record<string, string>,
  });
  launched.add(app);
  // 收尾时还有一轮在跑的，不等「停下并关掉」那个框。要测那个框的用例自己去关窗口
  const close = app.close.bind(app);
  app.close = async () => {
    await app
      .evaluate(({ BrowserWindow }) => {
        for (const win of BrowserWindow.getAllWindows()) win.removeAllListeners("close");
      })
      .catch(() => {});
    await close();
  };
  return app;
}

/** 用例失败时应用还开着，占着目录里的文件：先关掉再删。刚退出的 Chromium 也还占着几个，要重试 */
export async function dropUserData(userData: string): Promise<void> {
  for (const app of launched) await app.close().catch(() => {});
  launched.clear();
  await rm(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
