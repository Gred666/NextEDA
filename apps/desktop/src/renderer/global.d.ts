import type { NextedaBridge } from "../shared/bridge";

declare global {
  interface Window {
    nexteda: NextedaBridge;
  }
}
