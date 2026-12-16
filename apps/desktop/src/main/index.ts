import { join } from "node:path";
import {
  app,
  BrowserWindow,
  ipcMain,
  MessageChannelMain,
  nativeTheme,
  utilityProcess,
  type WebContents,
} from "electron";
import {
  AGENT_CONNECT_CHANNEL,
  AGENT_PORT_CHANNEL,
  AGENT_RESTART_CHANNEL,
  AGENT_STATE_CHANNEL,
  WORKER_CONFIG_ENV,
} from "../shared/agent-protocol";
import { APP_INFO_CHANNEL, type AppInfo } from "../shared/bridge";
import { ownPage } from "./guard";
import { applyTheme, titleBarOverlay, windowBackground } from "./theme";
import { workerConfigFromEnv } from "./worker-config";
import { type AgentClient, WorkerSupervisor } from "./worker-supervisor";

// electron-vite dev 构建给出渲染层的开发服务器地址。out/ 和安装包构建时整段折掉，不读这个环境变量，
// 否则谁设了它，主进程就去加载并信任它指向的来源（e2e/shell.spec.ts 守着）
const DEV_URL = import.meta.env.DEV ? process.env.ELECTRON_RENDERER_URL : undefined;
const PAGE_PATH = join(__dirname, "../renderer/index.html");
const WORKER_PATH = join(__dirname, "agent-worker.js");
const WORKER_READY_TIMEOUT_MS = 15_000;
const fromOwnPage = ownPage(PAGE_PATH, DEV_URL);

// Agent 跑在独立的 utilityProcess 里，主进程只看管它、给窗口接端口（docs/桌面端.md）
const worker = new WorkerSupervisor({
  fork: () =>
    utilityProcess.fork(WORKER_PATH, [], {
      serviceName: "NextEDA Agent Worker",
      env: { ...process.env, [WORKER_CONFIG_ENV]: JSON.stringify(workerConfigFromEnv(process.env)) },
    }),
  newChannel: () => new MessageChannelMain(),
  readyTimeoutMs: WORKER_READY_TIMEOUT_MS,
});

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

function clientOf(contents: WebContents): AgentClient {
  return {
    id: contents.id,
    sendState: (state) => contents.send(AGENT_STATE_CHANNEL, state),
    deliverPort: (port) => contents.postMessage(AGENT_PORT_CHANNEL, null, [port as Electron.MessagePortMain]),
  };
}

ipcMain.on(AGENT_CONNECT_CHANNEL, (event) => {
  if (!fromOwnPage(event.senderFrame?.url)) return;
  const contents = event.sender;
  worker.connect(clientOf(contents));
  contents.once("destroyed", () => worker.disconnect(contents.id));
});

ipcMain.handle(AGENT_RESTART_CHANNEL, (event) => {
  if (!fromOwnPage(event.senderFrame?.url)) {
    throw new Error("拒绝：请求不是来自本应用的页面");
  }
  worker.restart();
});

nativeTheme.on("updated", () => {
  for (const win of BrowserWindow.getAllWindows()) applyTheme(win, nativeTheme.shouldUseDarkColors);
});

app.whenReady().then(
  () => {
    worker.start();
    createWindow();
  },
  (err: unknown) => {
    console.error("应用启动失败", err);
    app.exit(1);
  },
);
app.on("before-quit", () => worker.stop());
app.on("window-all-closed", () => app.quit());
