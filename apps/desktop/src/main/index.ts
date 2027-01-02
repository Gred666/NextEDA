import { basename, dirname, join } from "node:path";
import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  MessageChannelMain,
  nativeTheme,
  safeStorage,
  session,
  shell,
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
import {
  APP_INFO_CHANNEL,
  type AppInfo,
  CLOSING_AGREE_CHANNEL,
  CLOSING_ASK_CHANNEL,
  CLOSING_HEARD_CHANNEL,
  CLOSING_STAKE_CHANNEL,
  NOTICES_CHANNEL,
  type NoticesResult,
  OPEN_EXTERNAL_CHANNEL,
  PICK_PLUGIN_CHANNEL,
} from "../shared/bridge";
import {
  type ExportStart,
  type FileOpenResult,
  type OpenRecentResult,
  PROJECT_CLOSE_CHANNEL,
  PROJECT_EXPORT_CHANNEL,
  PROJECT_FILE_OPEN_CHANNEL,
  PROJECT_FILES_CHANNEL,
  PROJECT_FORGET_CHANNEL,
  PROJECT_GET_CHANNEL,
  PROJECT_LOOK_CHANNEL,
  PROJECT_NOTE_CHANNEL,
  PROJECT_OPEN_CHANNEL,
  PROJECT_OPEN_RECENT_CHANNEL,
  PROJECT_RECENT_CHANNEL,
  PROJECT_TRUST_CHANNEL,
  type ProjectFilesResult,
  type ProjectView,
  type RecentProject,
} from "../shared/project";
import {
  DEFAULT_SETTINGS,
  type SaveResult,
  SETTINGS_GET_CHANNEL,
  SETTINGS_SAVE_CHANNEL,
  type Settings,
} from "../shared/settings";
import { externalUrl, ownPage } from "./guard";
import { locateHost } from "./host-locate";
import { readNotices } from "./notices";
import { dropOverrides } from "./overrides";
import { keepOffline, servePluginPages } from "./plugin-page";
import { findProjectFiles, resolveProjectFile } from "./project-files";
import { ProjectStore } from "./project-store";
import { SettingsStore } from "./settings-store";
import { parseSettingsUpdate } from "./settings-validate";
import { systemCrypto } from "./system-crypto";
import { applyTheme, titleBarOverlay, windowBackground } from "./theme";
import { workerLaunch } from "./worker-config";
import { type AgentClient, WorkerSupervisor } from "./worker-supervisor";

dropOverrides(process.env, app.isPackaged);

// electron-vite dev 构建给出渲染层的开发服务器地址。out/ 和安装包构建时整段折掉，不读这个环境变量，
// 否则谁设了它，主进程就去加载并信任它指向的来源（e2e/shell.spec.ts 守着）
const DEV_URL = import.meta.env.DEV ? process.env.ELECTRON_RENDERER_URL : undefined;
const PAGE_PATH = join(__dirname, "../renderer/index.html");
const WORKER_PATH = join(__dirname, "agent-worker.js");
const WORKER_READY_TIMEOUT_MS = 15_000;
const fromOwnPage = ownPage(PAGE_PATH, DEV_URL);

const secretCrypto = systemCrypto(safeStorage, process.platform);
let settingsStore: SettingsStore | undefined;
let projectStore: ProjectStore | undefined;
let currentProject: ProjectView = { dir: null, trusted: false };
/** 启动 Worker 时才解出密钥；fork 是同步的，所以设置和密钥在重启前先读好放这里 */
let launchSettings: { settings: Settings; keys: Awaited<ReturnType<SettingsStore["decryptKeys"]>> } = {
  settings: DEFAULT_SETTINGS,
  keys: {},
};
async function refreshLaunchSettings(): Promise<void> {
  if (!settingsStore) return;
  launchSettings = { settings: await settingsStore.load(), keys: await settingsStore.decryptKeys() };
  currentProject = (await projectStore?.get()) ?? currentProject;
}

// Agent 跑在独立的 utilityProcess 里，主进程只看管它、给窗口接端口（docs/桌面端.md）
const worker = new WorkerSupervisor({
  fork: () => {
    const host = locateHost({
      env: process.env,
      appPath: app.getAppPath(),
      resourcesPath: process.resourcesPath,
      packaged: app.isPackaged,
      platform: process.platform,
    });
    const { config, env } = workerLaunch(
      process.env,
      launchSettings.settings,
      launchSettings.keys,
      currentProject,
      host && {
        ...host,
        privateDirs: [app.getPath("userData")],
        // 宿主程序在安装目录里，用户可写，助手的命令不能改
        readOnlyDirs: app.isPackaged ? [dirname(process.resourcesPath)] : [],
      },
    );
    const { projectDir } = config;
    const pictures = projectDir
      ? { boardFile: projectStore?.boardFile(projectDir), sheetFile: projectStore?.sheetFile(projectDir) }
      : {};
    return utilityProcess.fork(WORKER_PATH, [], {
      serviceName: "NextEDA Agent Worker",
      env: { ...env, [WORKER_CONFIG_ENV]: JSON.stringify({ ...config, ...pictures }) } as Record<
        string,
        string
      >,
    });
  },
  newChannel: () => new MessageChannelMain(),
  readyTimeoutMs: WORKER_READY_TIMEOUT_MS,
});

/** 端到端测试时窗口放在屏幕外：不闪，也不抢正在用电脑的人的焦点（`playwright.config.ts` 设）。安装包不认这个变量 */
const OFFSCREEN = !app.isPackaged && process.env.NEXTEDA_OFFSCREEN_WINDOW === "1";

function createWindow(): void {
  const dark = nativeTheme.shouldUseDarkColors;
  const win = new BrowserWindow({
    width: 1440,
    height: 900,
    minWidth: 1024,
    minHeight: 640,
    show: false,
    ...(OFFSCREEN && { x: -20_000, y: 0, skipTaskbar: true }),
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
      // 屏幕外的窗口可能被当成后台页，动画和定时器会被限制
      backgroundThrottling: !OFFSCREEN,
    },
  });
  win.once("ready-to-show", () => {
    if (OFFSCREEN) win.showInactive();
    else win.show();
  });
  askBeforeClosing(win);
  const loading = DEV_URL ? win.loadURL(DEV_URL) : win.loadFile(PAGE_PATH);
  loading.catch((err: unknown) => {
    console.error("界面加载失败", err);
    app.exit(1);
  });
}

/** 关着会丢东西的窗口，由页面报上来 */
const atStake = new Set<WebContents>();
/** 问了、页面还没回一声的窗口 */
const unheard = new Map<WebContents, NodeJS.Timeout>();
/** 等页面回一声最多这么久。正常马上就回；放宽到 5 秒，页面只是忙了一下时不会没问就关 */
const HEARD_WAIT_MS = 5000;

function heard(contents: WebContents): void {
  clearTimeout(unheard.get(contents));
  unheard.delete(contents);
}

function closeNow(contents: WebContents): void {
  atStake.delete(contents);
  BrowserWindow.fromWebContents(contents)?.close();
}

/** 有一轮在跑时关窗口、退出：先不关，让页面问（design/设计.md 7.1.20）。页面答不了话时照常关，不能关不掉 */
function askBeforeClosing(win: BrowserWindow): void {
  const contents = win.webContents;
  const forget = () => {
    atStake.delete(contents);
    heard(contents);
  };
  win.on("close", (event) => {
    if (!atStake.has(contents)) return;
    event.preventDefault();
    // 框画在窗口里：从任务栏关一个最小化或被挡住的窗口，要先露出来
    if (win.isMinimized()) win.restore();
    if (!OFFSCREEN) win.focus();
    contents.send(CLOSING_ASK_CHANNEL);
    // 每次都重新确认页面还在；连着点不重新计时
    if (!unheard.has(contents))
      unheard.set(
        contents,
        setTimeout(() => closeNow(contents), HEARD_WAIT_MS),
      );
  });
  win.on("closed", forget);
  contents.on("render-process-gone", forget);
}

ipcMain.on(CLOSING_STAKE_CHANNEL, (event, stake: unknown) => {
  if (!fromOwnPage(event.senderFrame?.url)) return;
  if (stake === true) atStake.add(event.sender);
  else atStake.delete(event.sender);
});
ipcMain.on(CLOSING_AGREE_CHANNEL, (event) => {
  if (!fromOwnPage(event.senderFrame?.url)) return;
  closeNow(event.sender);
});
ipcMain.on(CLOSING_HEARD_CHANNEL, (event) => {
  if (fromOwnPage(event.senderFrame?.url)) heard(event.sender);
});

// 不让页面跳走、开新窗口或嵌 webview
app.on("web-contents-created", (_event, contents) => {
  contents.on("will-navigate", (event) => event.preventDefault());
  contents.on("will-attach-webview", (event) => event.preventDefault());
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
});

ipcMain.handle(OPEN_EXTERNAL_CHANNEL, async (event, url: unknown): Promise<boolean> => {
  if (!fromOwnPage(event.senderFrame?.url)) return false;
  const safe = externalUrl(url);
  if (!safe) return false;
  await shell.openExternal(safe);
  return true;
});

ipcMain.handle(NOTICES_CHANNEL, async (event): Promise<NoticesResult> => {
  if (!fromOwnPage(event.senderFrame?.url)) throw new Error("拒绝：请求不是来自本应用的页面");
  return readNotices({ packaged: app.isPackaged, resourcesPath: process.resourcesPath });
});

ipcMain.handle(APP_INFO_CHANNEL, (event): AppInfo => {
  if (!fromOwnPage(event.senderFrame?.url)) {
    throw new Error("拒绝：请求不是来自本应用的页面");
  }
  return {
    version: app.getVersion(),
    architecture: "v2",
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

ipcMain.handle(SETTINGS_GET_CHANNEL, (event) => {
  if (!fromOwnPage(event.senderFrame?.url)) throw new Error("拒绝：请求不是来自本应用的页面");
  return settingsStore?.view(process.env);
});

ipcMain.handle(SETTINGS_SAVE_CHANNEL, async (event, raw: unknown): Promise<SaveResult> => {
  if (!fromOwnPage(event.senderFrame?.url)) throw new Error("拒绝：请求不是来自本应用的页面");
  const parsed = parseSettingsUpdate(raw);
  if ("error" in parsed) return { ok: false, reason: parsed.error };
  if (!settingsStore) return { ok: false, reason: "设置还没准备好" };
  const saved = await settingsStore.save(parsed);
  if (!saved.ok) return saved;
  // 新设置要新进程才生效
  await refreshLaunchSettings();
  worker.restart();
  return { ok: true, view: await settingsStore.view(process.env) };
});

// 项目文件夹：路径由主进程的系统对话框选，渲染进程不能指定；改了项目或信任都要换新的 Worker
function projectHandler<T>(run: (store: ProjectStore, event: Electron.IpcMainInvokeEvent) => Promise<T>) {
  return async (event: Electron.IpcMainInvokeEvent): Promise<T> => {
    if (!fromOwnPage(event.senderFrame?.url)) throw new Error("拒绝：请求不是来自本应用的页面");
    if (!projectStore) throw new Error("项目设置还没准备好");
    return run(projectStore, event);
  };
}
const applyProject = async (view: ProjectView) => {
  currentProject = view;
  worker.restart();
  return view;
};
ipcMain.handle(
  PROJECT_GET_CHANNEL,
  projectHandler((store) => store.get()),
);
ipcMain.handle(
  PROJECT_OPEN_CHANNEL,
  projectHandler(async (store, event) => {
    const win = BrowserWindow.fromWebContents(event.sender);
    const options = { title: "打开项目文件夹", properties: ["openDirectory" as const] };
    const picked = win ? await dialog.showOpenDialog(win, options) : await dialog.showOpenDialog(options);
    const dir = picked.filePaths[0];
    return picked.canceled || !dir ? null : applyProject(await store.open(dir));
  }),
);
ipcMain.handle(
  PROJECT_CLOSE_CHANNEL,
  projectHandler(async (store) => applyProject(await store.close())),
);
ipcMain.handle(
  PROJECT_RECENT_CHANNEL,
  projectHandler((store) => store.recent()),
);
ipcMain.handle(PROJECT_OPEN_RECENT_CHANNEL, (event, dir: unknown) =>
  projectHandler(async (store): Promise<OpenRecentResult> => {
    const opened = await store.openRecent(dir);
    if (opened.ok) await applyProject(opened.view);
    return opened;
  })(event),
);
ipcMain.handle(PROJECT_FORGET_CHANNEL, (event, dir: unknown) =>
  projectHandler(async (store): Promise<RecentProject[]> => {
    if ((await store.forget(dir)).closed) await applyProject(await store.get());
    return store.recent();
  })(event),
);
ipcMain.handle(PROJECT_LOOK_CHANNEL, (event, dir: unknown) =>
  projectHandler((store) => store.look(dir))(event),
);
ipcMain.handle(PROJECT_NOTE_CHANNEL, (event, dir: unknown, status: unknown) =>
  projectHandler((store) => store.note(dir, status))(event),
);
ipcMain.handle(PROJECT_TRUST_CHANNEL, async (event, trusted: unknown) => {
  if (typeof trusted !== "boolean") throw new Error("参数不对");
  return projectHandler(async (store) => applyProject(await store.setTrusted(trusted)))(event);
});

// 打开工程文件、导出交付包：路径都由主进程定（扫描项目目录、系统保存对话框），渲染进程只能从列表里选
const fromPage = (event: Electron.IpcMainInvokeEvent) => {
  if (!fromOwnPage(event.senderFrame?.url)) throw new Error("拒绝：请求不是来自本应用的页面");
};

ipcMain.handle(PROJECT_FILES_CHANNEL, async (event): Promise<ProjectFilesResult> => {
  fromPage(event);
  const dir = currentProject.dir;
  if (!dir) return { ok: false, reason: "还没有打开项目" };
  return { ok: true, files: await findProjectFiles(dir, worker.projectFileKinds()) };
});

ipcMain.handle(PROJECT_FILE_OPEN_CHANNEL, async (event, file: unknown): Promise<FileOpenResult> => {
  fromPage(event);
  const dir = currentProject.dir;
  if (!dir) return { ok: false, reason: "还没有打开项目" };
  const resolved = await resolveProjectFile(dir, worker.projectFileKinds(), file);
  if (!resolved.ok) return resolved;
  // 交给系统，由关联的程序打开。出错时 openPath 返回原因文字
  const failure = await shell.openPath(resolved.path);
  return failure
    ? {
        ok: false,
        reason: `系统没能打开它：${failure}。多半是这台电脑上没装${resolved.openWith}，或者这种文件没有关联给它。`,
      }
    : { ok: true };
});

ipcMain.handle(PICK_PLUGIN_CHANNEL, async (event, kind: unknown): Promise<string | null> => {
  fromPage(event);
  const win = BrowserWindow.fromWebContents(event.sender);
  const options: Electron.OpenDialogOptions =
    kind === "zip"
      ? {
          title: "选插件的压缩包",
          properties: ["openFile"],
          filters: [{ name: "压缩包", extensions: ["zip"] }],
        }
      : { title: "选插件的文件夹", properties: ["openDirectory"] };
  const picked = win ? await dialog.showOpenDialog(win, options) : await dialog.showOpenDialog(options);
  return picked.canceled ? null : (picked.filePaths[0] ?? null);
});

ipcMain.handle(PROJECT_EXPORT_CHANNEL, async (event): Promise<ExportStart> => {
  fromPage(event);
  const dir = currentProject.dir;
  if (!dir) return { started: false };
  const win = BrowserWindow.fromWebContents(event.sender);
  const options = {
    title: "导出交付包",
    defaultPath: join(dirname(dir), `${basename(dir)}-交付包.zip`),
    filters: [{ name: "交付包（zip）", extensions: ["zip"] }],
  };
  const picked = win ? await dialog.showSaveDialog(win, options) : await dialog.showSaveDialog(options);
  if (picked.canceled || !picked.filePath) return { started: false };
  const outputPath = picked.filePath.toLowerCase().endsWith(".zip")
    ? picked.filePath
    : `${picked.filePath}.zip`;
  // 助手进程在重启或已退出时发不出去：要说出来，不然用户选完位置什么都没发生
  return worker.control({ type: "export-bundle", outputPath })
    ? { started: true }
    : {
        started: false,
        reason: "助手进程没在运行（正在重启或已退出），没有导出。等对话栏写「助手就绪」后再导出。",
      };
});

nativeTheme.on("updated", () => {
  for (const win of BrowserWindow.getAllWindows()) applyTheme(win, nativeTheme.shouldUseDarkColors);
});

app
  .whenReady()
  .then(async () => {
    settingsStore = new SettingsStore(app.getPath("userData"), secretCrypto);
    projectStore = new ProjectStore(app.getPath("userData"));
    await refreshLaunchSettings();
    servePluginPages(session.defaultSession);
    if (!DEV_URL) await keepOffline(session.defaultSession);
    worker.start();
    createWindow();
  })
  .catch((err: unknown) => {
    console.error("应用启动失败", err);
    app.exit(1);
  });
// 不用 before-quit：那时窗口还可能不让关，助手不能先停掉
app.on("will-quit", () => worker.stop());
app.on("window-all-closed", () => app.quit());
