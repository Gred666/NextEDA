import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { ErrorBoundary } from "./ErrorBoundary";
import { installScrollbars } from "./shell/overlay-scrollbar";
import "./tokens.css";

installScrollbars();
const root = document.getElementById("root");
if (!root) throw new Error("页面缺少 #root");
createRoot(root).render(
  <StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </StrictMode>,
);
