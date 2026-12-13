import { join } from "node:path";
import { app, BrowserWindow, ipcMain, nativeTheme } from "electron";
import { APP_INFO_CHANNEL, type AppInfo } from "../shared/bridge";
import { ownPage } from "./guard";
import { applyTheme, titleBarOverlay, windowBackground } from "./theme";

// electron-vite dev 构建给出渲染层的开发服务器地址。out/ 和安装包构建时整段折掉，不读这个环境变量，
// 否则谁设了它，主进程就去加载并信任它指向的来源（e2e/shell.spec.ts 守着）
const DEV_URL = import.meta.env.DEV ? process.env.ELECTRON_RENDERER_URL : undefined;
const PAGE_PATH = join(__dirname, "../renderer/index.html");
const fromOwnPage = ownPage(PAGE_PATH, DEV_URL);

function createWindow(): void {
  const dark = nativeTheme.shouldUseDarkColors;
  const win = new BrowserWindow({
    width: 1440,
    height: 900,
    minWidth: 1024,
    minHeight: 640,
    show: false,
    title: "NextEDA",
    backgroundColor: windowBackground(dark),
    titleBarStyle: "hidden",
    titleBarOverlay: titleBarOverlay(dark),
    webPreferences: {
      preload: join(__dirname, "../preload/index.js"),
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      webviewTag: false,
      spellcheck: false,
    },
  });
  win.once("ready-to-show", () => win.show());
  const loading = DEV_URL ? win.loadURL(DEV_URL) : win.loadFile(PAGE_PATH);
  loading.catch((err: unknown) => {
    console.error("界面加载失败", err);
    app.exit(1);
  });
}

// 不让页面跳走、开新窗口或嵌 webview
app.on("web-contents-created", (_event, contents) => {
  contents.on("will-navigate", (event) => event.preventDefault());
  contents.on("will-attach-webview", (event) => event.preventDefault());
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
});

ipcMain.handle(APP_INFO_CHANNEL, (event): AppInfo => {
  if (!fromOwnPage(event.senderFrame?.url)) {
    throw new Error("拒绝：请求不是来自本应用的页面");
  }
  return {
    version: app.getVersion(),
    architecture: "v2",
    hostConnected: false,
  };
});

nativeTheme.on("updated", () => {
  for (const win of BrowserWindow.getAllWindows()) applyTheme(win, nativeTheme.shouldUseDarkColors);
});

app.whenReady().then(createWindow, (err: unknown) => {
  console.error("应用启动失败", err);
  app.exit(1);
});
app.on("window-all-closed", () => app.quit());
