/**
 * 画布的镜头：内容按 `scale` 缩放后平移 `(x, y)`，只对应一个 CSS `transform`。这里全是纯计算。
 */
export interface Camera {
  x: number;
  y: number;
  s: number;
}

export interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Size {
  width: number;
  height: number;
}

export const HOME: Camera = { x: 0, y: 0, s: 1 };

/** 图比画布小时最多缩到一半；放大到 16 倍够看清大图上的一个引脚号 */
export const MIN_SCALE = 0.5;
export const MAX_SCALE = 16;
const clampScale = (s: number) => Math.min(MAX_SCALE, Math.max(MIN_SCALE, s));

/** 以画布上的 `(px, py)` 为中心缩放：指针底下的那一点不动 */
export function zoomAt(cam: Camera, factor: number, px: number, py: number): Camera {
  const s = clampScale(cam.s * factor);
  const r = s / cam.s;
  return { s, x: px - (px - cam.x) * r, y: py - (py - cam.y) * r };
}

/** `preserveAspectRatio="xMidYMid meet"`：SVG 坐标里的框在没缩放时落在画布的哪里 */
export function toView(box: Box, viewBox: Box, view: Size): Box {
  const k = Math.min(view.width / viewBox.width, view.height / viewBox.height);
  const ox = (view.width - viewBox.width * k) / 2 - viewBox.x * k;
  const oy = (view.height - viewBox.height * k) / 2 - viewBox.y * k;
  return { x: ox + box.x * k, y: oy + box.y * k, width: box.width * k, height: box.height * k };
}

/** 把画布坐标里的框摆到中间。`fill` 是框最多占画布的比例，`most` 是最多放大几倍 */
export function frameBox(box: Box, view: Size, fill: number, most = MAX_SCALE): Camera {
  if (box.width <= 0 || box.height <= 0 || view.width <= 0 || view.height <= 0) return HOME;
  const s = clampScale(Math.min(most, (view.width * fill) / box.width, (view.height * fill) / box.height));
  return {
    s,
    x: view.width / 2 - s * (box.x + box.width / 2),
    y: view.height / 2 - s * (box.y + box.height / 2),
  };
}

/** 浮在画布上的改前改后和缩放按钮占掉的地方，对准器件时让开（和样式表里的位置一致） */
function insets(view: Size, toggled: boolean): { top: number; bottom: number } {
  return view.width <= 520 ? { top: 92, bottom: 8 } : { top: toggled ? 48 : 8, bottom: 48 };
}

/** 把图坐标里的框摆进没被按钮占掉的那一块。`toggled`：上方浮着切换按钮；`card`：底下浮着的东西有多高 */
export function aimAt(
  box: Box,
  viewBox: Box,
  view: Size,
  {
    fill,
    most,
    toggled,
    card = 0,
  }: { fill: number; most?: number | undefined; toggled: boolean; card?: number },
): Camera {
  const { top, bottom } = insets(view, toggled);
  const free = { width: view.width, height: view.height - top - bottom - card };
  const cam = frameBox(toView(box, viewBox, view), free, fill, most);
  return cam === HOME ? HOME : { ...cam, y: cam.y + top };
}

export function union(boxes: readonly Box[]): Box | null {
  if (boxes.length === 0) return null;
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const b of boxes) {
    x0 = Math.min(x0, b.x);
    y0 = Math.min(y0, b.y);
    x1 = Math.max(x1, b.x + b.width);
    y1 = Math.max(y1, b.y + b.height);
  }
  return { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
}

export interface Motion {
  cam: Camera;
  /** 每秒的变化量 */
  velocity: Camera;
}

/** M3 standard spatial 的弹簧（阻尼比 0.9，刚度 300），和样稿一致 */
const STIFFNESS = 300;
const DAMPING = 2 * 0.9 * Math.sqrt(STIFFNESS);
const KEYS = ["x", "y", "s"] as const;

/**
 * 弹簧走 `dt` 秒。位置和速度都带着走，所以中途换目标是从当前位置、当前速度接着走。
 * 到了目标附近返回 `done`。
 */
export function springStep(motion: Motion, goal: Camera, dt: number): Motion & { done: boolean } {
  const cam = { ...motion.cam };
  const velocity = { ...motion.velocity };
  let done = true;
  for (const k of KEYS) {
    // 半隐式欧拉，分小步：掉帧时也不会发散
    const steps = Math.ceil(dt / 0.004);
    const h = dt / steps;
    for (let i = 0; i < steps; i++) {
      velocity[k] += (STIFFNESS * (goal[k] - cam[k]) - DAMPING * velocity[k]) * h;
      cam[k] += velocity[k] * h;
    }
    const near = k === "s" ? 0.001 : 0.2;
    if (Math.abs(goal[k] - cam[k]) > near || Math.abs(velocity[k]) > near * 10) done = false;
  }
  return done ? { cam: { ...goal }, velocity: { x: 0, y: 0, s: 0 }, done } : { cam, velocity, done };
}

/** 松手后带着原来的速度滑一段：目标是按这个速度再走 `FLING_SECONDS` 秒的地方 */
export const FLING_SECONDS = 0.16;
export function fling(cam: Camera, vx: number, vy: number): Camera {
  return { s: cam.s, x: cam.x + vx * FLING_SECONDS, y: cam.y + vy * FLING_SECONDS };
}
