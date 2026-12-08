import { contextBridge, ipcRenderer } from "electron";
import { CORE_VERSION_CHANNEL, type NextedaBridge } from "../shared/bridge";

const bridge: NextedaBridge = {
  coreVersion: () => ipcRenderer.invoke(CORE_VERSION_CHANNEL),
};

contextBridge.exposeInMainWorld("nexteda", bridge);
