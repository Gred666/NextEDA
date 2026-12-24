import { join } from "node:path";
import { _electron as electron, expect, test } from "@playwright/test";
import { freshUserData } from "./user-data";

test("安全默认、最小预加载桥、CSP 挡外网、没有图时只有居中的对话", async () => {
  const app = await electron.launch({ args: [".", freshUserData()], cwd: join(__dirname, "..") });
  const page = await app.firstWindow();
  const errors: string[] = [];
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));

  await expect(page).toHaveTitle("NextEDA");
  await expect(page.getByRole("banner").getByRole("status")).toContainText("还没有打开项目");
  const talk = page.getByRole("region", { name: "和 NextEDA 团队对话" });
  await expect(talk).toBeVisible();
  await expect(page.getByRole("region", { name: "图和检查结果" })).toHaveCount(0);
  expect(errors).toEqual([]);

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
    require: typeof (globalThis as { require?: unknown }).require,
  }));
  expect(surface).toEqual({
    bridge: ["appInfo", "openExternal", "painted", "notices", "settings", "project", "agent"],
    project: [
      "chooseRoot",
      "close",
      "create",
      "edaFiles",
      "exportBundle",
      "forget",
      "get",
      "keepDrawing",
      "noteStatus",
      "open",
      "openInEda",
      "openRecent",
      "recent",
      "root",
      "setTrusted",
    ],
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
  const app = await electron.launch({
    args: [".", freshUserData()],
    cwd: join(__dirname, ".."),
    env: { ...process.env, ELECTRON_RENDERER_URL: "http://127.0.0.1:9/" },
  });
  const page = await app.firstWindow();
  expect(page.url()).toMatch(/^file:.*\/out\/renderer\/index\.html$/);
  await expect(page.getByRole("banner").getByRole("status")).toContainText("还没有打开项目");
  await app.close();
});
