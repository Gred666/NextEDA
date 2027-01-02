import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import { dropUserData, launchApp } from "./launch";

let userData: string;
test.beforeEach(() => {
  userData = mkdtempSync(join(tmpdir(), "nexteda-shell-ud-"));
});
test.afterEach(() => dropUserData(userData));

test("安全默认、最小预加载桥、CSP 挡外网、没有图时只有居中的对话", async () => {
  const app = await launchApp(userData, process.env);
  const page = await app.firstWindow();
  const errors: string[] = [];
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));

  await expect(page).toHaveTitle("NextEDA");
  await expect(page.getByRole("banner").getByRole("status")).toContainText("还没有打开项目");
  const talk = page.getByRole("region", { name: "和 NextEDA 团队对话" });
  await expect(talk).toBeVisible();
  await expect(page.getByRole("region", { name: "图和检查结果" })).toHaveCount(0);
  expect(errors).toEqual([]);

  if (process.env.NEXTEDA_OFFSCREEN_WINDOW === "1") {
    const seen = await app.evaluate(({ BrowserWindow, screen }) =>
      BrowserWindow.getAllWindows().some((w) => {
        const b = w.getBounds();
        const on = screen
          .getAllDisplays()
          .some(
            ({ bounds: d }) =>
              b.x < d.x + d.width && b.x + b.width > d.x && b.y < d.y + d.height && b.y + b.height > d.y,
          );
        return on || w.isFocused();
      }),
    );
    expect(seen, "跑测试时窗口不该出现在屏幕上，也不该抢焦点").toBe(false);
  }

  const prefs = await app.evaluate(({ BrowserWindow }) => {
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
    agent: Object.keys((globalThis as unknown as { nexteda: { agent: object } }).nexteda.agent).sort(),
    project: Object.keys((globalThis as unknown as { nexteda: { project: object } }).nexteda.project).sort(),
    settings: Object.keys(
      (globalThis as unknown as { nexteda: { settings: object } }).nexteda.settings,
    ).sort(),
    closing: Object.keys((globalThis as unknown as { nexteda: { closing: object } }).nexteda.closing).sort(),
    require: typeof (globalThis as { require?: unknown }).require,
  }));
  expect(surface).toEqual({
    bridge: ["appInfo", "openExternal", "notices", "pickPlugin", "settings", "project", "closing", "agent"],
    project: [
      "boardLook",
      "close",
      "exportBundle",
      "files",
      "forget",
      "get",
      "noteStatus",
      "open",
      "openFile",
      "openRecent",
      "recent",
      "setTrusted",
    ],
    closing: ["agree", "onAsk", "setStake"],
    settings: ["get", "save"],
    agent: ["connect", "onState", "restart"],
    require: "undefined",
  });

  const csp = await page.locator('meta[http-equiv="Content-Security-Policy"]').getAttribute("content");
  expect(csp).toContain("connect-src 'none'");
  const blocked = await page.evaluate(() =>
    fetch("https://example.com").then(
      () => false,
      () => true,
    ),
  );
  expect(blocked).toBe(true);

  await app.close();
});

test("out/ 不认 ELECTRON_RENDERER_URL：照样加载自己的页面", async () => {
  const app = await launchApp(userData, {
    ...process.env,
    ELECTRON_RENDERER_URL: "http://127.0.0.1:9/",
  });
  const page = await app.firstWindow();
  expect(page.url()).toMatch(/^file:.*\/out\/renderer\/index\.html$/);
  await expect(page.getByRole("banner").getByRole("status")).toContainText("还没有打开项目");
  await app.close();
});
