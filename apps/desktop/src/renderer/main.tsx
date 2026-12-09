import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { ErrorBoundary } from "./ErrorBoundary";
import "./tokens.css";

const root = document.getElementById("root");
if (!root) throw new Error("页面缺少 #root");
// 开发态可以用 #preview=<名字> 看核验面板的样例；生产构建里 DEV 为 false，这段连同样例一起折掉
const content = import.meta.env.DEV ? (
  await import("./verification/Preview").then(({ DevRoot }) => <DevRoot app={<App />} />)
) : (
  <App />
);
createRoot(root).render(
  <StrictMode>
    <ErrorBoundary>{content}</ErrorBoundary>
  </StrictMode>,
);
