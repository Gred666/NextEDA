import { contextBridge, type IpcRendererEvent, ipcRenderer } from "electron";
import {
  CORE_VERSION_CHANNEL,
  type NextedaBridge,
  SESSION_CHANNEL,
  type SessionEvent,
  VERIFICATION_CHANNEL,
} from "../shared/bridge";

const bridge: NextedaBridge = {
  coreVersion: () => ipcRenderer.invoke(CORE_VERSION_CHANNEL),
  session: {
    startThread: () => ipcRenderer.invoke(SESSION_CHANNEL.threadStart),
    startTurn: (params) => ipcRenderer.invoke(SESSION_CHANNEL.turnStart, params),
    cancelTurn: (params) => ipcRenderer.invoke(SESSION_CHANNEL.turnCancel, params),
    answer: (id, decision) => ipcRenderer.send(SESSION_CHANNEL.answer, id, decision),
    onEvent(listener) {
      // 不把 IpcRendererEvent 交给页面：它带着 sender，能反过来给主进程发任意消息
      const forward = (_event: IpcRendererEvent, message: SessionEvent): void => listener(message);
      ipcRenderer.on(SESSION_CHANNEL.event, forward);
      return () => {
        ipcRenderer.off(SESSION_CHANNEL.event, forward);
      };
    },
  },
  verification: {
    projectCurrent: () => ipcRenderer.invoke(VERIFICATION_CHANNEL.projectCurrent),
    report: (params) => ipcRenderer.invoke(VERIFICATION_CHANNEL.report, params),
  },
};

contextBridge.exposeInMainWorld("nexteda", bridge);
