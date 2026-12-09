import { join } from "node:path";
import { app, BrowserWindow, type IpcMainInvokeEvent, ipcMain } from "electron";
import type { Decision } from "../protocol/generated";
import {
  CORE_VERSION_CHANNEL,
  type CoreVersion,
  SESSION_CHANNEL,
  VERIFICATION_CHANNEL,
} from "../shared/bridge";
import { type CoreCommand, coreArg, coreCommand, MOCK_CORE, probeVersion } from "./core";
import { BAD_PARAMS, fields, isText, ownPage, turnParams } from "./guard";
import { windowSession } from "./window-session";

// electron-vite dev 构建给出渲染层的开发服务器地址。out/ 和安装包构建时整段折掉，不读这个环境变量，
// 否则谁设了它，主进程就去加载并信任它指向的来源（e2e/shell.spec.ts 守着）
const DEV_URL = import.meta.env.DEV ? process.env.ELECTRON_RENDERER_URL : undefined;
const PAGE_PATH = join(__dirname, "../renderer/index.html");
const fromOwnPage = ownPage(PAGE_PATH, DEV_URL);

const REJECTED = "拒绝：请求不是来自本应用的页面";

/** `--core=` 指向的核心怎么拉起；拉不起时给原因 */
function resolveCore(): CoreCommand | { reason: string } {
  const core = coreArg(process.argv);
  if (!core) return { reason: "没有指定核心：用 --core=<核心可执行文件> 或 --core=mock 启动" };
  // 安装包的 fuses 关了 RunAsNode，借外壳跑 mock 会再开一个应用窗口，所以只在开发和 out/ 里给用
  if (core === MOCK_CORE && app.isPackaged) return { reason: "安装包不带 mock 核心" };
  return coreCommand(core, join(__dirname, "mock-core.js"));
}

const sessions = new Map<number, ReturnType<typeof windowSession>>();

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
  const { webContents } = win;
  const id = webContents.id;
  sessions.set(id, windowSession(webContents, resolveCore));
  webContents.once("destroyed", () => sessions.delete(id));
  win.once("ready-to-show", () => win.show());
  const loading = DEV_URL ? win.loadURL(DEV_URL) : win.loadFile(PAGE_PATH);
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
  if (!fromOwnPage(event.senderFrame?.url)) return { ok: false, reason: REJECTED };
  const core = resolveCore();
  if ("reason" in core) return { ok: false, reason: core.reason };
  return probeVersion({ ...core, args: [...core.args, "--version"] });
});

// 渲染层传来的参数不可信：只认来自本应用页面的请求，参数在 guard.ts 核对后再交给生成类型约束的会话
const sessionOf = (event: IpcMainInvokeEvent) =>
  fromOwnPage(event.senderFrame?.url) ? sessions.get(event.sender.id) : undefined;

ipcMain.handle(
  SESSION_CHANNEL.threadStart,
  (event) => sessionOf(event)?.startThread() ?? { ok: false, reason: REJECTED },
);
ipcMain.handle(SESSION_CHANNEL.turnStart, (event, params: unknown) => {
  const session = sessionOf(event);
  if (!session) return { ok: false, reason: REJECTED };
  const p = turnParams(params);
  return "reason" in p ? p : session.startTurn(p);
});
ipcMain.handle(SESSION_CHANNEL.turnCancel, (event, params: unknown) => {
  const session = sessionOf(event);
  if (!session) return { ok: false, reason: REJECTED };
  const p = fields(params, ["threadId", "turnId"]);
  return p ? session.cancelTurn({ threadId: p.threadId, turnId: p.turnId }) : BAD_PARAMS;
});
ipcMain.handle(
  VERIFICATION_CHANNEL.projectCurrent,
  (event) => sessionOf(event)?.projectCurrent() ?? { ok: false, reason: REJECTED },
);
ipcMain.handle(VERIFICATION_CHANNEL.report, (event, params: unknown) => {
  const session = sessionOf(event);
  if (!session) return { ok: false, reason: REJECTED };
  const p = fields(params, ["projectId"]);
  return p ? session.verificationReport({ projectId: p.projectId }) : BAD_PARAMS;
});
const DECISIONS: readonly Decision[] = ["allow", "deny"];
ipcMain.on(SESSION_CHANNEL.answer, (event, id: unknown, decision: unknown) => {
  if (!fromOwnPage(event.senderFrame?.url) || !isText(id)) return;
  const verdict = DECISIONS.find((d) => d === decision);
  if (verdict) sessions.get(event.sender.id)?.answer(id, verdict);
});

app.whenReady().then(createWindow, (err: unknown) => {
  console.error("应用启动失败", err);
  app.exit(1);
});
app.on("window-all-closed", () => app.quit());
