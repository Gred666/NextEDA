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
  CLOSING_AGREE_CHANNEL,
  CLOSING_ASK_CHANNEL,
  CLOSING_HEARD_CHANNEL,
  CLOSING_STAKE_CHANNEL,
  type NextedaBridge,
  NOTICES_CHANNEL,
  OPEN_EXTERNAL_CHANNEL,
  PICK_PLUGIN_CHANNEL,
} from "../shared/bridge";
import {
  PROJECT_BOARD_CHANNEL,
  PROJECT_CLOSE_CHANNEL,
  PROJECT_EXPORT_CHANNEL,
  PROJECT_FILE_OPEN_CHANNEL,
  PROJECT_FILES_CHANNEL,
  PROJECT_FORGET_CHANNEL,
  PROJECT_GET_CHANNEL,
  PROJECT_NOTE_CHANNEL,
  PROJECT_OPEN_CHANNEL,
  PROJECT_OPEN_RECENT_CHANNEL,
  PROJECT_RECENT_CHANNEL,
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
  notices: () => ipcRenderer.invoke(NOTICES_CHANNEL),
  pickPlugin: (kind) => ipcRenderer.invoke(PICK_PLUGIN_CHANNEL, kind),
  settings: {
    get: () => ipcRenderer.invoke(SETTINGS_GET_CHANNEL),
    save: (update) => ipcRenderer.invoke(SETTINGS_SAVE_CHANNEL, update),
  },
  project: {
    get: () => ipcRenderer.invoke(PROJECT_GET_CHANNEL),
    open: () => ipcRenderer.invoke(PROJECT_OPEN_CHANNEL),
    setTrusted: (trusted) => ipcRenderer.invoke(PROJECT_TRUST_CHANNEL, trusted),
    close: () => ipcRenderer.invoke(PROJECT_CLOSE_CHANNEL),
    recent: () => ipcRenderer.invoke(PROJECT_RECENT_CHANNEL),
    openRecent: (dir) => ipcRenderer.invoke(PROJECT_OPEN_RECENT_CHANNEL, dir),
    forget: (dir) => ipcRenderer.invoke(PROJECT_FORGET_CHANNEL, dir),
    boardLook: (dir) => ipcRenderer.invoke(PROJECT_BOARD_CHANNEL, dir),
    noteStatus: (dir, status) => ipcRenderer.invoke(PROJECT_NOTE_CHANNEL, dir, status),
    files: () => ipcRenderer.invoke(PROJECT_FILES_CHANNEL),
    openFile: (file) => ipcRenderer.invoke(PROJECT_FILE_OPEN_CHANNEL, file),
    exportBundle: () => ipcRenderer.invoke(PROJECT_EXPORT_CHANNEL),
  },
  closing: {
    setStake: (stake) => ipcRenderer.send(CLOSING_STAKE_CHANNEL, stake),
    onAsk(ask) {
      const handler = () => {
        // 先回一声：主进程等不到就当页面答不了话，照常关
        ipcRenderer.send(CLOSING_HEARD_CHANNEL);
        ask();
      };
      ipcRenderer.on(CLOSING_ASK_CHANNEL, handler);
      return () => {
        ipcRenderer.off(CLOSING_ASK_CHANNEL, handler);
      };
    },
    agree: () => ipcRenderer.send(CLOSING_AGREE_CHANNEL),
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
