import { join } from "node:path";
import { app, BrowserWindow, ipcMain } from "electron";
import { CORE_VERSION_CHANNEL, type CoreVersion } from "../shared/bridge";
import { coreArg, coreCommand, MOCK_CORE, probeVersion } from "./core";

// electron-vite 开发模式下给出渲染层的开发服务器地址；打包后没有，读本地文件
const DEV_URL = process.env.ELECTRON_RENDERER_URL;

function fromOwnPage(url: string | undefined): boolean {
  if (!url) return false;
  return DEV_URL ? url.startsWith(DEV_URL) : url.startsWith("file://");
}

function createWindow(): void {
  const win = new BrowserWindow({
    width: 1440,
    height: 900,
    minWidth: 1024,
    minHeight: 640,
    show: false,
    title: "NextEDA",
    backgroundColor: "#f5f4ef",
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
  const loading = DEV_URL ? win.loadURL(DEV_URL) : win.loadFile(join(__dirname, "../renderer/index.html"));
  loading.catch((err: unknown) => {
    console.error("界面加载失败", err);
    app.exit(1);
  });
}

// 不让页面跳走、开新窗口或嵌 webview；以后打开嘉立创下单页另加白名单接口（D10、D21）
app.on("web-contents-created", (_event, contents) => {
  contents.on("will-navigate", (event) => event.preventDefault());
  contents.on("will-attach-webview", (event) => event.preventDefault());
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
});

ipcMain.handle(CORE_VERSION_CHANNEL, async (event): Promise<CoreVersion> => {
  if (!fromOwnPage(event.senderFrame?.url)) return { ok: false, reason: "拒绝：请求不是来自本应用的页面" };
  const core = coreArg(process.argv);
  if (!core) return { ok: false, reason: "没有指定核心：用 --core=<核心可执行文件> 或 --core=mock 启动" };
  // 安装包的 fuses 关了 RunAsNode，借外壳跑 mock 会再开一个应用窗口，所以只在开发和 out/ 里给用
  if (core === MOCK_CORE && app.isPackaged) return { ok: false, reason: "安装包不带 mock 核心" };
  const command = coreCommand(core, join(__dirname, "mock-core.js"));
  return probeVersion({ ...command, args: [...command.args, "--version"] });
});

app.whenReady().then(createWindow, (err: unknown) => {
  console.error("应用启动失败", err);
  app.exit(1);
});
app.on("window-all-closed", () => app.quit());
