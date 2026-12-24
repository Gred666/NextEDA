import { contextBridge, ipcRenderer } from "electron";
import {
  AGENT_CONNECT_CHANNEL,
  AGENT_PORT_CHANNEL,
  AGENT_PORT_WINDOW_MESSAGE,
  AGENT_RESTART_CHANNEL,
  AGENT_STATE_CHANNEL,
  type WorkerState,
} from "../shared/agent-protocol";
import {
  APP_INFO_CHANNEL,
  type NextedaBridge,
  NOTICES_CHANNEL,
  OPEN_EXTERNAL_CHANNEL,
  PAINTED_CHANNEL,
} from "../shared/bridge";
import {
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
} from "../shared/project";
import { SETTINGS_GET_CHANNEL, SETTINGS_SAVE_CHANNEL } from "../shared/settings";

// 预加载的 tsconfig 没有 dom 库；这里只用到 window.postMessage 一个函数
interface PageWindow {
  postMessage(message: unknown, targetOrigin: string, transfer: object[]): void;
}

const bridge: NextedaBridge = {
  appInfo: () => ipcRenderer.invoke(APP_INFO_CHANNEL),
  openExternal: (url) => ipcRenderer.invoke(OPEN_EXTERNAL_CHANNEL, url),
  painted: () => ipcRenderer.send(PAINTED_CHANNEL),
  notices: () => ipcRenderer.invoke(NOTICES_CHANNEL),
  settings: {
    get: () => ipcRenderer.invoke(SETTINGS_GET_CHANNEL),
    save: (update) => ipcRenderer.invoke(SETTINGS_SAVE_CHANNEL, update),
  },
  project: {
    get: () => ipcRenderer.invoke(PROJECT_GET_CHANNEL),
    open: () => ipcRenderer.invoke(PROJECT_OPEN_CHANNEL),
    create: (said) => ipcRenderer.invoke(PROJECT_CREATE_CHANNEL, said),
    keepDrawing: (image) => ipcRenderer.invoke(PROJECT_KEEP_DRAWING_CHANNEL, image),
    root: () => ipcRenderer.invoke(PROJECT_ROOT_CHANNEL),
    chooseRoot: () => ipcRenderer.invoke(PROJECT_CHOOSE_ROOT_CHANNEL),
    setTrusted: (trusted) => ipcRenderer.invoke(PROJECT_TRUST_CHANNEL, trusted),
    close: () => ipcRenderer.invoke(PROJECT_CLOSE_CHANNEL),
    recent: () => ipcRenderer.invoke(PROJECT_RECENT_CHANNEL),
    openRecent: (dir) => ipcRenderer.invoke(PROJECT_OPEN_RECENT_CHANNEL, dir),
    forget: (dir) => ipcRenderer.invoke(PROJECT_FORGET_CHANNEL, dir),
    noteStatus: (dir, status) => ipcRenderer.invoke(PROJECT_NOTE_CHANNEL, dir, status),
    edaFiles: () => ipcRenderer.invoke(PROJECT_EDA_FILES_CHANNEL),
    openInEda: (file) => ipcRenderer.invoke(PROJECT_EDA_OPEN_CHANNEL, file),
    exportBundle: () => ipcRenderer.invoke(PROJECT_EXPORT_CHANNEL),
  },
  agent: {
    connect: () => ipcRenderer.send(AGENT_CONNECT_CHANNEL),
    restart: () => ipcRenderer.invoke(AGENT_RESTART_CHANNEL),
    onState(listener) {
      const handler = (_event: unknown, state: WorkerState) => listener(state);
      ipcRenderer.on(AGENT_STATE_CHANNEL, handler);
      return () => {
        ipcRenderer.off(AGENT_STATE_CHANNEL, handler);
      };
    },
  },
};

// contextIsolation 下主进程的端口只到得了预加载这个世界；转进页面主世界要走 window.postMessage（Electron MessagePort 教程）。
// 页面一侧要核对 event.source === window，只认这条
ipcRenderer.on(AGENT_PORT_CHANNEL, (event) => {
  (globalThis as unknown as PageWindow).postMessage({ channel: AGENT_PORT_WINDOW_MESSAGE }, "*", event.ports);
});

contextBridge.exposeInMainWorld("nexteda", bridge);
