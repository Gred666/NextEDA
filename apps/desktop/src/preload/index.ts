import { contextBridge, ipcRenderer } from "electron";
import { APP_INFO_CHANNEL, type NextedaBridge } from "../shared/bridge";

const bridge: NextedaBridge = {
  appInfo: () => ipcRenderer.invoke(APP_INFO_CHANNEL),
};

contextBridge.exposeInMainWorld("nexteda", bridge);
