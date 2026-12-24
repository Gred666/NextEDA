import { basename, dirname, join } from "node:path";
import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  MessageChannelMain,
  nativeTheme,
  safeStorage,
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
  NOTICES_CHANNEL,
  type NoticesResult,
  OPEN_EXTERNAL_CHANNEL,
  PAINTED_CHANNEL,
} from "../shared/bridge";
import {
  CREATE_TEXT_LIMIT,
  type EdaFilesResult,
  type EdaOpenResult,
  type ExportStart,
  type OpenRecentResult,
  PROJECT_CHOOSE_ROOT_CHANNEL,
  PROJECT_CLOSE_CHANNEL,
  PROJECT_CREATE_CHANNEL,
  PROJECT_EDA_FILES_CHANNEL,
  PROJECT_EDA_OPEN_CHANNEL,
  PROJECT_EXPORT_CHANNEL,
  PROJECT_FORGET_CHANNEL,
  PROJECT_GET_CHANNEL,
  PROJECT_KEEP_DRAWING_CHANNEL,
  PROJECT_NOTE_CHANNEL,
  PROJECT_OPEN_CHANNEL,
  PROJECT_OPEN_RECENT_CHANNEL,
  PROJECT_RECENT_CHANNEL,
  PROJECT_ROOT_CHANNEL,
  PROJECT_TRUST_CHANNEL,
  type ProjectView,
  type RecentProject,
} from "../shared/project";
import {
  DEFAULT_SETTINGS,
  KEY_ENV,
  MODEL_CONTROL,
  type SaveResult,
  SETTINGS_GET_CHANNEL,
  SETTINGS_SAVE_CHANNEL,
  type Settings,
} from "../shared/settings";
import { DrawingStore } from "./drawing-store";
import { findEdaFiles, resolveEdaFile } from "./eda-files";
import { externalUrl, ownPage } from "./guard";
import { locateHost } from "./host-locate";
import { createProjectDir } from "./new-project";
import { readNotices } from "./notices";
import { ProjectStore } from "./project-store";
import { type SecretCrypto, SettingsStore } from "./settings-store";
import { parseSettingsUpdate } from "./settings-validate";
import { applyTheme, titleBarOverlay, windowBackground } from "./theme";
import { workerLaunch } from "./worker-config";
import { type AgentClient, WorkerSupervisor } from "./worker-supervisor";

// electron-vite dev 构建给出渲染层的开发服务器地址。out/ 和安装包构建时整段折掉，不读这个环境变量，
// 否则谁设了它，主进程就去加载并信任它指向的来源（e2e/shell.spec.ts 守着）
const DEV_URL = import.meta.env.DEV ? process.env.ELECTRON_RENDERER_URL : undefined;
const PAGE_PATH = join(__dirname, "../renderer/index.html");
const WORKER_PATH = join(__dirname, "agent-worker.js");
const WORKER_READY_TIMEOUT_MS = 15_000;
const SHOW_AT_LATEST_MS = 3000;
const fromOwnPage = ownPage(PAGE_PATH, DEV_URL);

// 密钥用系统的加密保存（Windows 是 DPAPI），异步接口：同步的那三个在 Electron 46 移除。Linux 上后端是明文（basic_text）
// 等于没有保护，当作不能加密，设置页拒绝收密钥（docs/桌面端.md「设置与密钥」）
const secretCrypto: SecretCrypto = {
  async unavailableReason() {
    if (!(await safeStorage.isAsyncEncryptionAvailable())) return "系统没有可用的密钥存储";
    if (process.platform === "linux" && safeStorage.getSelectedStorageBackend() === "basic_text") {
      return "没有检测到密码管理器（gnome-libsecret 或 kwallet），加密形同明文";
    }
    return undefined;
  },
  encrypt: (plain) => safeStorage.encryptStringAsync(plain),
  async decrypt(cipher) {
    const { result, shouldReEncrypt } = await safeStorage.decryptStringAsync(cipher);
    return { plain: result, reEncrypt: shouldReEncrypt };
  },
};
let settingsStore: SettingsStore | undefined;
let projectStore: ProjectStore | undefined;
let drawingStore: DrawingStore | undefined;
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
/** 现在的设置和项目下，Worker 该拿到的配置和环境 */
function launch() {
  const host = locateHost({
    env: process.env,
    appPath: app.getAppPath(),
    resourcesPath: process.resourcesPath,
    packaged: app.isPackaged,
    platform: process.platform,
  });
  return workerLaunch(process.env, launchSettings.settings, launchSettings.keys, currentProject, host);
}

const worker = new WorkerSupervisor({
  fork: () => {
    const { config, env } = launch();
    return utilityProcess.fork(WORKER_PATH, [], {
      serviceName: "NextEDA Agent Worker",
      env: { ...env, [WORKER_CONFIG_ENV]: JSON.stringify(config) } as Record<string, string>,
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
  // 页面读齐了状态、画好首页才亮出窗口，不让人看到控件挪位。页面出了事没报上来时，过几秒照样亮，好看到报错
  const show = () => {
    clearTimeout(fallback);
    if (win.isDestroyed() || win.isVisible()) return;
    if (OFFSCREEN) win.showInactive();
    else win.show();
  };
  const fallback = setTimeout(show, SHOW_AT_LATEST_MS);
  win.webContents.ipc.once(PAINTED_CHANNEL, show);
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
  nativeTheme.themeSource = parsed.settings.theme ?? "system";
  // 在跑的助手直接换模型，对话不丢；没在跑（起不来、崩了）就用新设置重起
  await refreshLaunchSettings();
  const next = launch();
  const keys = Object.fromEntries(Object.values(KEY_ENV).map((name) => [name, next.env[name]]));
  if (!worker.control({ type: MODEL_CONTROL, config: next.config, keys })) worker.restart();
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
/** 新项目建在哪：设置里改过的，否则「文档/NextEDA」。安装包不认环境变量，它只给端到端测试用 */
async function projectsRoot(store: ProjectStore): Promise<string> {
  const override = app.isPackaged ? undefined : process.env.NEXTEDA_PROJECTS_ROOT;
  return override || (await store.root()) || join(app.getPath("documents"), "NextEDA");
}
ipcMain.handle(PROJECT_ROOT_CHANNEL, projectHandler(projectsRoot));
ipcMain.handle(
  PROJECT_CHOOSE_ROOT_CHANNEL,
  projectHandler(async (store, event) => {
    const win = BrowserWindow.fromWebContents(event.sender);
    const options = {
      title: "新项目建在哪个文件夹里",
      properties: ["openDirectory" as const, "createDirectory" as const],
    };
    const picked = win ? await dialog.showOpenDialog(win, options) : await dialog.showOpenDialog(options);
    const dir = picked.filePaths[0];
    if (!picked.canceled && dir) await store.setRoot(dir);
    return projectsRoot(store);
  }),
);
ipcMain.handle(PROJECT_KEEP_DRAWING_CHANNEL, (event, image: unknown) =>
  projectHandler(async () => {
    const dir = currentProject.dir;
    return dir !== null && ((await drawingStore?.keep(dir, image)) ?? false);
  })(event),
);

// 新项目：渲染进程只给那句话，位置和名字由主进程定。刚建的空文件夹里没有别人的东西，直接可写；
// 只有这一条路会不问就信任，打开已有文件夹仍是只读起步
ipcMain.handle(PROJECT_CREATE_CHANNEL, (event, said: unknown) =>
  projectHandler(async (store): Promise<OpenRecentResult> => {
    if (typeof said !== "string") return { ok: false, reason: "参数不对" };
    const root = await projectsRoot(store);
    let dir: string;
    try {
      dir = await createProjectDir(root, said.slice(0, CREATE_TEXT_LIMIT));
    } catch (e) {
      return {
        ok: false,
        reason: `没能在 ${root} 里建项目文件夹：${e instanceof Error ? e.message : String(e)}`,
      };
    }
    await store.open(dir);
    return { ok: true, view: await applyProject(await store.setTrusted(true)) };
  })(event),
);
ipcMain.handle(
  PROJECT_CLOSE_CHANNEL,
  projectHandler(async (store) => applyProject(await store.close())),
);
const boards = async (store: ProjectStore): Promise<RecentProject[]> =>
  Promise.all(
    (await store.recent()).map(async (r) => {
      const drawing = await drawingStore?.read(r.dir);
      return drawing ? { ...r, drawing } : r;
    }),
  );
ipcMain.handle(PROJECT_RECENT_CHANNEL, projectHandler(boards));
ipcMain.handle(PROJECT_OPEN_RECENT_CHANNEL, (event, dir: unknown) =>
  projectHandler(async (store): Promise<OpenRecentResult> => {
    const opened = await store.openRecent(dir);
    if (opened.ok) await applyProject(opened.view);
    return opened;
  })(event),
);
ipcMain.handle(PROJECT_FORGET_CHANNEL, (event, dir: unknown) =>
  projectHandler(async (store): Promise<RecentProject[]> => {
    const gone = await store.forget(dir);
    if (gone.closed) await applyProject(await store.get());
    if (typeof dir === "string") await drawingStore?.forget(dir);
    return boards(store);
  })(event),
);
ipcMain.handle(PROJECT_NOTE_CHANNEL, (event, dir: unknown, status: unknown) =>
  projectHandler((store) => store.note(dir, status))(event),
);
ipcMain.handle(PROJECT_TRUST_CHANNEL, async (event, trusted: unknown) => {
  if (typeof trusted !== "boolean") throw new Error("参数不对");
  return projectHandler(async (store) => applyProject(await store.setTrusted(trusted)))(event);
});

// 在嘉立创里打开、导出交付包：路径都由主进程定（扫描项目目录、系统保存对话框），渲染进程只能从列表里选
const fromPage = (event: Electron.IpcMainInvokeEvent) => {
  if (!fromOwnPage(event.senderFrame?.url)) throw new Error("拒绝：请求不是来自本应用的页面");
};

ipcMain.handle(PROJECT_EDA_FILES_CHANNEL, async (event): Promise<EdaFilesResult> => {
  fromPage(event);
  const dir = currentProject.dir;
  if (!dir) return { ok: false, reason: "还没有打开项目" };
  return { ok: true, files: await findEdaFiles(dir) };
});

ipcMain.handle(PROJECT_EDA_OPEN_CHANNEL, async (event, file: unknown): Promise<EdaOpenResult> => {
  fromPage(event);
  const dir = currentProject.dir;
  if (!dir) return { ok: false, reason: "还没有打开项目" };
  const resolved = await resolveEdaFile(dir, file);
  if (!resolved.ok) return resolved;
  // 交给系统：用 .eprj3 关联的程序（嘉立创EDA）打开。出错时 openPath 返回原因文字
  const failure = await shell.openPath(resolved.path);
  return failure
    ? {
        ok: false,
        reason: `系统没能打开它：${failure}。多半是这台电脑上没装嘉立创EDA，或者 .eprj3 没有关联给它。`,
      }
    : { ok: true };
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
    drawingStore = new DrawingStore(app.getPath("userData"));
    await refreshLaunchSettings();
    nativeTheme.themeSource = launchSettings.settings.theme ?? "system";
    worker.start();
    createWindow();
  })
  .catch((err: unknown) => {
    console.error("应用启动失败", err);
    app.exit(1);
  });
app.on("before-quit", () => worker.stop());
app.on("window-all-closed", () => app.quit());
