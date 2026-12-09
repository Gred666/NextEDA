import { join } from "node:path";
import { _electron as electron, expect, test } from "@playwright/test";

test("安全默认、只暴露预加载的三组接口、CSP 挡外网、--core=mock 连上 mock 核心", async () => {
  const app = await electron.launch({ args: [".", "--core=mock"], cwd: join(__dirname, "..") });
  const page = await app.firstWindow();
  const errors: string[] = [];
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));

  await expect(page).toHaveTitle("NextEDA");
  await expect(page.getByRole("status")).toHaveText("核心 mock-core 0.1.0");
  expect(errors).toEqual([]);

  const prefs = await app.evaluate(({ BrowserWindow }) => {
    // getLastWebPreferences 不在 Electron 的类型声明里，但运行时有，是 Electron 自己的测试用的接口
    const contents = BrowserWindow.getAllWindows()[0]?.webContents as unknown as {
      getLastWebPreferences(): { contextIsolation?: boolean; sandbox?: boolean; nodeIntegration?: boolean };
    };
    const p = contents.getLastWebPreferences();
    return {
      contextIsolation: p?.contextIsolation,
      sandbox: p?.sandbox,
      nodeIntegration: p?.nodeIntegration,
    };
  });
  expect(prefs).toEqual({ contextIsolation: true, sandbox: true, nodeIntegration: false });

  const surface = await page.evaluate(() => ({
    bridge: Object.keys((globalThis as unknown as { nexteda: object }).nexteda),
    require: typeof (globalThis as { require?: unknown }).require,
  }));
  expect(surface).toEqual({ bridge: ["coreVersion", "session", "verification"], require: "undefined" });

  const csp = await page.locator('meta[http-equiv="Content-Security-Policy"]').getAttribute("content");
  expect(csp).toContain("connect-src 'none'");
  // CSP 在发请求前就拦下，不会真的连外网
  const blocked = await page.evaluate(() =>
    fetch("https://example.com").then(
      () => false,
      () => true,
    ),
  );
  expect(blocked).toBe(true);

  await app.close();
});

test("out/ 不认 ELECTRON_RENDERER_URL：照样加载自己的页面，会话照常", async () => {
  const app = await electron.launch({
    args: [".", "--core=mock"],
    cwd: join(__dirname, ".."),
    env: { ...process.env, ELECTRON_RENDERER_URL: "http://127.0.0.1:9/" },
  });
  const page = await app.firstWindow();
  expect(page.url()).toMatch(/^file:.*\/out\/renderer\/index\.html$/);
  await expect(page.getByRole("status")).toHaveText("核心 mock-core 0.1.0");
  await app.close();
});
