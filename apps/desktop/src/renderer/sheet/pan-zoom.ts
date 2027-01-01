import {
  type KeyboardEvent,
  type PointerEvent,
  type MouseEvent as ReactMouseEvent,
  type RefObject,
  useCallback,
  useEffect,
  useRef,
} from "react";
import { type Camera, fling, HOME, springStep, zoomAt } from "./camera";

const reduced = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** 镜头：只写 `transform`；动的时候提升成合成层，停下就撤掉，让浏览器按新倍数重新栅格化 */
function useCamera(world: RefObject<HTMLDivElement | null>, painted?: (cam: Camera) => void) {
  const state = useRef({ cam: HOME, velocity: { x: 0, y: 0, s: 0 }, goal: HOME, raf: 0, last: 0, rest: 0 });
  const after = useRef(painted);
  after.current = painted;
  const paint = useCallback(() => {
    const { cam } = state.current;
    if (world.current) world.current.style.transform = `translate(${cam.x}px, ${cam.y}px) scale(${cam.s})`;
    after.current?.(cam);
  }, [world]);
  const moving = useCallback(
    (on: boolean) => {
      const s = state.current;
      clearTimeout(s.rest);
      if (on) {
        if (world.current) world.current.style.willChange = "transform";
        return;
      }
      // 停稳一会儿再撤：连续滚轮之间不来回提升
      s.rest = window.setTimeout(() => {
        if (world.current) world.current.style.willChange = "";
      }, 400);
    },
    [world],
  );
  const stop = useCallback(() => {
    const s = state.current;
    cancelAnimationFrame(s.raf);
    s.raf = 0;
    s.goal = s.cam;
    s.velocity = { x: 0, y: 0, s: 0 };
  }, []);
  /** 立刻到位（拖动跟手、减少动态效果、窗口改大小） */
  const jump = useCallback(
    (cam: Camera) => {
      stop();
      state.current.cam = cam;
      state.current.goal = cam;
      paint();
    },
    [paint, stop],
  );
  const fly = useCallback(
    (goal: Camera, velocity?: Camera) => {
      const s = state.current;
      if (reduced()) return jump(goal);
      s.goal = goal;
      if (velocity) s.velocity = velocity;
      moving(true);
      if (s.raf) return;
      s.last = performance.now();
      const tick = (now: number) => {
        const dt = Math.min(0.032, Math.max(0.001, (now - s.last) / 1000));
        s.last = now;
        const next = springStep(s, s.goal, dt);
        s.cam = next.cam;
        s.velocity = next.velocity;
        paint();
        if (next.done) {
          s.raf = 0;
          moving(false);
        } else s.raf = requestAnimationFrame(tick);
      };
      s.raf = requestAnimationFrame(tick);
    },
    [jump, moving, paint],
  );
  useEffect(
    () => () => {
      cancelAnimationFrame(state.current.raf);
      clearTimeout(state.current.rest);
    },
    [],
  );
  return { state, jump, fly, stop, moving };
}

const PAN_STEP = 80;

type Box = RefObject<HTMLDivElement | null>;

/**
 * 画布的镜头和手势：滚轮和按钮缩放、拖动、点选、方向键。原理图和 PCB 是同一套手感。
 * `world` 是跟着镜头动的那一层，`canvas` 是收手势的整块画布。
 */
export function usePanZoom(
  canvas: Box,
  world: Box,
  on: {
    /** 用户自己动了镜头 */
    moved: () => void;
    /** 按 0：回到默认的样子 */
    home: () => void;
    /** 没拖动就是点：点中的元素（可能在别的层上） */
    picked: (at: Element | null) => void;
    /** 按 Esc */
    left: () => void;
    /** 镜头每画一帧：不跟着图一起放大的东西要自己摆 */
    painted?: (cam: Camera) => void;
  },
) {
  const camera = useCamera(world, on.painted);
  const center = () => ({
    x: (canvas.current?.clientWidth ?? 0) / 2,
    y: (canvas.current?.clientHeight ?? 0) / 2,
  });
  const zoom = (factor: number, at = center()) => {
    on.moved();
    camera.fly(zoomAt(camera.state.current.goal, factor, at.x, at.y));
  };
  const pan = (dx: number, dy: number) => {
    on.moved();
    const g = camera.state.current.goal;
    camera.fly({ s: g.s, x: g.x + dx, y: g.y + dy });
  };

  // 滚轮要 preventDefault，React 的监听是被动的，自己挂
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;
  useEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      // 按行滚的鼠标换算成像素；触控板捏合是带 ctrl 的小步长
      const delta = e.deltaY * (e.deltaMode === 1 ? 32 : 1);
      zoomRef.current(Math.exp(-delta * (e.ctrlKey ? 0.01 : 0.0022)), {
        x: e.clientX - r.left,
        y: e.clientY - r.top,
      });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [canvas]);

  // 拖动 1:1 跟手，松手带着原来的速度滑一段；按下即停住正在飞的镜头
  const drag = useRef<{
    id: number;
    x: number;
    y: number;
    from: Camera;
    moved: boolean;
    trail: { x: number; y: number; t: number }[];
  } | null>(null);
  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || (e.target as Element).closest("button, aside")) return;
    camera.stop();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = {
      id: e.pointerId,
      x: e.clientX,
      y: e.clientY,
      from: camera.state.current.cam,
      moved: false,
      trail: [{ x: e.clientX, y: e.clientY, t: e.timeStamp }],
    };
  };
  const onPointerMove = (e: PointerEvent) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.hypot(dx, dy) < 4) return;
    if (!d.moved) {
      d.moved = true;
      camera.moving(true);
      on.moved();
    }
    camera.jump({ s: d.from.s, x: d.from.x + dx, y: d.from.y + dy });
    d.trail.push({ x: e.clientX, y: e.clientY, t: e.timeStamp });
    while (d.trail.length > 2 && e.timeStamp - (d.trail[0]?.t ?? 0) > 100) d.trail.shift();
  };
  const onPointerUp = (e: PointerEvent) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    drag.current = null;
    if (!d.moved) {
      // 指针被画布捕获了，按坐标找点中的东西
      on.picked(document.elementFromPoint(e.clientX, e.clientY));
      return;
    }
    camera.moving(false);
    const first = d.trail[0];
    // 停住了再松手就不滑
    if (!first || e.timeStamp - (d.trail.at(-1)?.t ?? 0) > 60) return;
    const seconds = Math.max(0.016, (e.timeStamp - first.t) / 1000);
    const vx = (e.clientX - first.x) / seconds;
    const vy = (e.clientY - first.y) / seconds;
    if (Math.hypot(vx, vy) < 100) return;
    camera.fly(fling(camera.state.current.cam, vx, vy), { x: vx, y: vy, s: 0 });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const action: Record<string, () => void> = {
      ArrowLeft: () => pan(PAN_STEP, 0),
      ArrowRight: () => pan(-PAN_STEP, 0),
      ArrowUp: () => pan(0, PAN_STEP),
      ArrowDown: () => pan(0, -PAN_STEP),
      "+": () => zoom(1.4),
      "=": () => zoom(1.4),
      "-": () => zoom(1 / 1.4),
      "0": on.home,
      Escape: on.left,
    };
    const run = action[e.key];
    if (!run) return;
    e.preventDefault();
    e.stopPropagation();
    run();
  };

  const onDoubleClick = (e: ReactMouseEvent<HTMLDivElement>) => {
    if ((e.target as Element).closest("button, aside")) return;
    const r = e.currentTarget.getBoundingClientRect();
    zoom(2, { x: e.clientX - r.left, y: e.clientY - r.top });
  };
  return {
    camera,
    zoom,
    onKeyDown,
    gestures: { onPointerDown, onPointerMove, onPointerUp, onPointerCancel: onPointerUp, onDoubleClick },
  };
}
