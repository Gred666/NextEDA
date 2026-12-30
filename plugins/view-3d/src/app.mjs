import { NOTHING_YET, readScene } from "./scene.mjs";
import { createViewer } from "./viewer.mjs";

const canvas = document.getElementById("c");
const stateEl = document.getElementById("state");
const barEl = document.querySelector(".bar");
const sideBtns = [...document.querySelectorAll("[data-side]")];
const post = (msg) => { if (window.parent && window.parent !== window) window.parent.postMessage(msg, "*"); };

function showState(kind, title, desc) {
  stateEl.hidden = !kind;
  barEl.hidden = Boolean(kind);
  stateEl.dataset.kind = kind || "";
  stateEl.textContent = "";
  if (!kind) return;
  const card = Object.assign(document.createElement("div"), { className: "state-card" });
  const h = Object.assign(document.createElement("p"), { className: "state-title" });
  const m = Object.assign(document.createElement("span"), { className: "state-mark", textContent: kind === "error" ? "▲ " : "" });
  h.append(m, document.createTextNode(title));
  card.append(h, Object.assign(document.createElement("p"), { className: "state-desc", textContent: desc }));
  stateEl.append(card);
}

const setTheme = (theme) => {
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
  else delete document.documentElement.dataset.theme;
  viewer?.syncTheme();
};
const syncSideButtons = (side) => { for (const b of sideBtns) b.setAttribute("aria-pressed", String(b.dataset.side === side)); };

let viewer = null;
try {
  viewer = createViewer(canvas, {
    onError: (msg) => showState("error", "无法显示 3D 模型", msg),
    onRestore: () => (viewer.getState().hasModel ? showState(null) : showState("empty", "还没有 PCB 3D 文件", NOTHING_YET)),
  });
  showState("empty", "还没有 PCB 3D 文件", NOTHING_YET);
} catch (err) {
  showState("error", "WebGL2 不可用", String(err?.message || err));
}

let nextId = 1;
const waiting = new Map();
/** Ask the desktop, as an MCP client does. */
const ask = (method, params) => new Promise((resolve, reject) => {
  const id = nextId++;
  waiting.set(id, { resolve, reject });
  post({ jsonrpc: "2.0", id, method, params });
});
const readText = async (uri) => {
  const { contents } = await ask("resources/read", { uri });
  if (typeof contents?.[0]?.text !== "string") throw new Error("3D 文件不是文本格式");
  return contents[0].text;
};

let newest = 0;
async function applyScene(result) {
  const scene = readScene(result);
  if (!scene) return;
  const mine = ++newest;
  if (scene.kind !== "model") {
    viewer?.clearModel();
    showState(scene.kind, "无法显示 3D 模型", scene.text);
    return;
  }
  try {
    if (!viewer) throw new Error("WebGL2 渲染器未初始化");
    if (!viewer.getState().hasModel) showState("loading", "正在读取 3D 模型", "大的板子要等几秒。");
    const [objText, mtlText] = await Promise.all([readText(scene.obj), scene.mtl ? readText(scene.mtl) : undefined]);
    if (mine !== newest) return; // a newer model came while this one was being read
    viewer.loadModel(objText, mtlText);
    syncSideButtons("top"); showState(null);
  } catch (err) {
    if (mine !== newest) return;
    viewer?.clearModel();
    showState("error", "无法显示 3D 模型", String(err?.message || err));
  }
}

window.addEventListener("message", ({ data: msg, source }) => {
  // Only the desktop: the page of another plugin can reach this frame too, and could put its own model here.
  if (source !== window.parent) return;
  if (!msg || typeof msg !== "object" || msg.jsonrpc !== "2.0") return;
  if (msg.method === undefined) {
    const asked = waiting.get(msg.id);
    waiting.delete(msg.id);
    if (msg.error) asked?.reject(new Error(msg.error.message));
    else asked?.resolve(msg.result);
  } else if (msg.method === "ui/notifications/host-context-changed") setTheme(msg.params?.theme);
  else if (msg.method === "ui/notifications/tool-result") applyScene(msg.params);
  else if (msg.method === "ui/resource-teardown") post({ jsonrpc: "2.0", id: msg.id, result: {} });
});

barEl.addEventListener("click", (e) => {
  const btn = e.target.closest("button");
  if (!btn || !viewer) return;
  if (btn.dataset.side) { viewer.setSide(btn.dataset.side); syncSideButtons(btn.dataset.side); }
  else if (btn.dataset.act === "fit") viewer.fitToView();
  else if (btn.dataset.act === "in") viewer.zoomBy(0.8);
  else if (btn.dataset.act === "out") viewer.zoomBy(1.25);
});
window.addEventListener("resize", () => viewer?.resize());
window.addEventListener("keydown", (e) => {
  if (!viewer || e.metaKey || e.ctrlKey || e.altKey) return;
  const k = e.key.toLowerCase();
  if (k === "f" || k === "0") viewer.fitToView();
  else if (k === "t" || k === "b") { const s = k === "b" ? "bottom" : "top"; viewer.setSide(s); syncSideButtons(s); }
  else if (k === "+" || k === "=") viewer.zoomBy(0.8);
  else if (k === "-") viewer.zoomBy(1.25);
  else if (k === "arrowleft") viewer.orbitBy(0.15, 0);
  else if (k === "arrowright") viewer.orbitBy(-0.15, 0);
  else if (k === "arrowup") viewer.orbitBy(0, 0.15);
  else if (k === "arrowdown") viewer.orbitBy(0, -0.15);
});
window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => viewer?.syncTheme());
ask("ui/initialize", { protocolVersion: "2026-01-26", appInfo: { name: "nexteda.view-3d", version: "0.2.0" }, appCapabilities: {} }).then((host) => {
  setTheme(host.hostContext?.theme);
  post({ jsonrpc: "2.0", method: "ui/notifications/initialized" });
});
