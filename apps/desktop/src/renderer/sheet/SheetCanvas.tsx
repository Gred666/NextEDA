import {
  type KeyboardEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { BoardEvidence, DiffImage } from "../../shared/agent-protocol";
import { evidenceMark } from "../board/labels";
import { imageSrc } from "../chat/DecisionCard";
import { Mark } from "../Mark";
import {
  type Box,
  type Camera,
  fling,
  frameBox,
  HOME,
  mergeOverlapping,
  springStep,
  toView,
  union,
  zoomAt,
} from "./camera";
import { useSheetFocus } from "./focus";
import { changedRefs, readParts, type SheetPart } from "./model";
import { splitRefs } from "./refs";
import styles from "./Sheet.module.css";
import { sanitizeSheet } from "./sanitize";

export type Side = "before" | "after";
const SIDES: readonly Side[] = ["before", "after"];
const SVG_NS = "http://www.w3.org/2000/svg";

/** 一张图：能净化的是内联的 SVG，其余（PNG、解析不了的）按图片放 */
interface Sheet {
  svg: SVGSVGElement | null;
  src: string | undefined;
  parts: Map<string, SheetPart>;
  /** SVG 是因为净化失败才按图片放的 */
  flat: boolean;
}

function decode(image: DiffImage): string {
  return new TextDecoder().decode(Uint8Array.from(atob(image.data), (c) => c.charCodeAt(0)));
}

function build(image: DiffImage | undefined): Sheet | null {
  if (!image) return null;
  const src = imageSrc(image);
  const svg = src && image.mime === "image/svg+xml" ? sanitizeSheet(decode(image)) : null;
  return {
    svg,
    src,
    parts: svg ? readParts(svg) : new Map(),
    flat: !svg && image.mime === "image/svg+xml",
  };
}

/** 画好以后量出来的几何，单位是 SVG 坐标 */
interface Geometry {
  viewBox: Box;
  parts: Map<string, Box>;
  /** 器件、导线和网络标记占的范围，打开时对准它，图框和标题栏不占画面 */
  content: Box | null;
}

/** 元素在整张图坐标里的框（自己或祖先带 `transform` 的也算对） */
function boxOf(svg: SVGSVGElement, el: Element): Box {
  const g = el as SVGGraphicsElement;
  const b = g.getBBox();
  const root = svg.getScreenCTM();
  const own = g.getScreenCTM();
  if (!root || !own) return b;
  const m = root.inverse().multiply(own);
  const corners = [
    [b.x, b.y],
    [b.x + b.width, b.y + b.height],
    [b.x + b.width, b.y],
    [b.x, b.y + b.height],
  ].map(([x, y]) => new DOMPoint(x, y).matrixTransform(m));
  const xs = corners.map((p) => p.x);
  const ys = corners.map((p) => p.y);
  return {
    x: Math.min(...xs),
    y: Math.min(...ys),
    width: Math.max(...xs) - Math.min(...xs),
    height: Math.max(...ys) - Math.min(...ys),
  };
}
const solid = (b: Box) => b.width > 0 || b.height > 0;

function measure(sheet: Sheet): Geometry | null {
  const { svg } = sheet;
  if (!svg) return null;
  const { x, y, width, height } = svg.viewBox.baseVal;
  const parts = new Map<string, Box>();
  for (const part of sheet.parts.values()) {
    const box = union(part.groups.map((g) => boxOf(svg, g)).filter(solid));
    if (box) parts.set(part.ref, box);
  }
  const drawn = svg.querySelectorAll(
    'g[c_partid="part"], g[c_partid="netflag"], [c_partid="wire"], [c_partid="noconnect"], [c_partid="netport"]',
  );
  return {
    viewBox: { x, y, width, height },
    parts,
    content: union([...drawn].map((el) => boxOf(svg, el)).filter(solid)),
  };
}

function shape(tag: "path" | "rect", attrs: Record<string, string>): SVGElement {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
}

/** 点中器件用的透明块和「其余变淡」的那一层，加在图的最上面 */
function addOverlay(svg: SVGSVGElement, geometry: Geometry): void {
  svg.querySelector("[data-overlay]")?.remove();
  const overlay = document.createElementNS(SVG_NS, "g");
  overlay.setAttribute("data-overlay", "");
  overlay.append(shape("path", { class: styles.veil ?? "", "fill-rule": "evenodd" }));
  for (const [ref, b] of geometry.parts) {
    const spot = shape("rect", {
      class: styles.spot ?? "",
      "data-ref": ref,
      x: String(b.x - 3),
      y: String(b.y - 3),
      width: String(b.width + 6),
      height: String(b.height + 6),
      rx: "4",
    });
    overlay.append(spot);
  }
  svg.append(overlay);
}

/** 除了 `lit` 之外都盖住 */
function light(svg: SVGSVGElement, geometry: Geometry, lit: readonly string[]): void {
  const veil = svg.querySelector(`[data-overlay] > path`);
  if (!veil) return;
  const holes = mergeOverlapping(
    lit.flatMap((ref) => {
      const b = geometry.parts.get(ref);
      return b ? [{ x: b.x - 6, y: b.y - 6, width: b.width + 12, height: b.height + 12 }] : [];
    }),
  );
  if (holes.length > 0) {
    const v = geometry.viewBox;
    const outer = `M${v.x - v.width * 4} ${v.y - v.height * 4}h${v.width * 9}v${v.height * 9}h${-v.width * 9}z`;
    const inner = holes.map((h) => `M${h.x} ${h.y}h${h.width}v${h.height}h${-h.width}z`);
    veil.setAttribute("d", outer + inner.join(""));
  }
  veil.classList.toggle(styles.on ?? "on", holes.length > 0);
}

/** 超过这么多节点算大图：变淡层不做渐变、器件不做悬停底色（它们每变一次都要整张重画） */
const BIG = 30_000;

const reduced = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** 镜头：只写 `transform`；动的时候提升成合成层，停下就撤掉，让浏览器按新倍数重新栅格化 */
function useCamera(world: React.RefObject<HTMLDivElement | null>) {
  const state = useRef({ cam: HOME, velocity: { x: 0, y: 0, s: 0 }, goal: HOME, raf: 0, last: 0, rest: 0 });
  const paint = useCallback(() => {
    const { cam } = state.current;
    if (world.current) world.current.style.transform = `translate(${cam.x}px, ${cam.y}px) scale(${cam.s})`;
  }, [world]);
  // 图一直是一个合成层：动的时候浏览器只搬现成的栅格。停下后撤一帧再提升，让它按新倍数栅格化一次，
  // 这样下一次动手时层已经在了（大图上临时提升要整张重画，实测一帧几百毫秒）
  const moving = useCallback(
    (on: boolean) => {
      const s = state.current;
      clearTimeout(s.rest);
      if (on || !world.current) return;
      s.rest = window.setTimeout(() => {
        const el = world.current;
        if (!el) return;
        el.style.willChange = "auto";
        requestAnimationFrame(() =>
          requestAnimationFrame(() => {
            el.style.willChange = "";
          }),
        );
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

export function SheetCanvas({
  before,
  after,
  side,
  pending,
  evidence,
  active,
}: {
  before: DiffImage | undefined;
  after: DiffImage | undefined;
  side: Side;
  /** 还在等用户决定：没有别的要看时，改动处原样、其余变淡 */
  pending: boolean;
  evidence: BoardEvidence[];
  /** 原理图页正开着。没开着时只是被别的页盖住：不给整棵图树加 `inert` 或改可见性（大图上一次样式重算上百毫秒） */
  active: boolean;
}) {
  // 图一到手就净化、放进页面并量好（这时可能还没翻到原理图页），翻过来时不用等
  const sheets = useMemo(() => ({ before: build(before), after: build(after) }), [before, after]);
  const sheet = sheets[side];
  const canvas = useRef<HTMLDivElement>(null);
  const world = useRef<HTMLDivElement>(null);
  const layers = useRef<Record<Side, HTMLDivElement | null>>({ before: null, after: null });
  const geometry = useRef<Partial<Record<Side, Geometry>>>({});
  const [measured, setMeasured] = useState(0);
  const camera = useCamera(world);
  const focus = useSheetFocus((s) => s.focus);
  const asked = useSheetFocus((s) => s.asked);
  /** 镜头停在默认位置（器件区）还是整张图上；用户自己动过就都不是 */
  const [view, setView] = useState<"content" | "whole" | "own">("content");
  const viewRef = useRef(view);
  viewRef.current = view;

  const changed = useMemo(() => {
    const b = sheets.before;
    const a = sheets.after;
    return b?.svg && a?.svg ? changedRefs(b.parts, a.parts) : { before: [], after: [] };
  }, [sheets]);

  useEffect(() => {
    useSheetFocus
      .getState()
      .setRefs(new Set([...(sheets.before?.parts.keys() ?? []), ...(sheets.after?.parts.keys() ?? [])]));
    return () => useSheetFocus.getState().setRefs(new Set());
  }, [sheets]);

  useLayoutEffect(() => {
    geometry.current = {};
    for (const s of SIDES) {
      const layer = layers.current[s];
      const svg = sheets[s]?.svg;
      if (!layer || !svg) continue;
      layer.replaceChildren(svg);
      const g = measure(sheets[s] as Sheet);
      if (g) {
        addOverlay(svg, g);
        geometry.current[s] = g;
      }
    }
    setView("content");
    setMeasured((n) => n + 1);
  }, [sheets]);

  const size = useCallback(() => {
    const el = canvas.current;
    return { width: el?.clientWidth ?? 0, height: el?.clientHeight ?? 0 };
  }, []);

  /** 器件区的默认镜头 */
  const contentCamera = useCallback((): Camera => {
    const g = geometry.current[side] ?? geometry.current.after ?? geometry.current.before;
    const box = g?.content;
    return g && box ? frameBox(toView(box, g.viewBox, size()), size(), 0.94) : HOME;
  }, [side, size]);

  const focusCamera = useCallback(
    (refs: readonly string[]): Camera | null => {
      const g = geometry.current[side];
      if (!g) return null;
      const box = union(refs.flatMap((r) => g.parts.get(r) ?? []));
      if (!box) return null;
      const home = contentCamera();
      return frameBox(toView(box, g.viewBox, size()), size(), 0.45, Math.max(2.4, home.s * 2.2));
    },
    [contentCamera, side, size],
  );

  // 打开时和画布改大小时对准器件区（用户动过镜头就不抢）
  // biome-ignore lint/correctness/useExhaustiveDependencies: measured 变了说明几何换了一套
  useEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const settle = () => {
      if (viewRef.current === "content") camera.jump(contentCamera());
      else if (viewRef.current === "whole") camera.jump(HOME);
    };
    settle();
    const observer = new ResizeObserver(settle);
    observer.observe(el);
    return () => observer.disconnect();
  }, [measured]);

  // 有人点了位号（对话、图上、物料表）：镜头滑过去；取消了就回器件区
  const seen = useRef(asked);
  useEffect(() => {
    if (seen.current === asked) return;
    seen.current = asked;
    const target = focus.length > 0 ? focusCamera(focus) : null;
    if (target) {
      setView("own");
      camera.fly(target);
    } else if (focus.length === 0) {
      setView("content");
      camera.fly(contentCamera());
    }
  }, [asked, focus, focusCamera, contentCamera, camera.fly]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: measured 变了要给新图重新盖一层
  useEffect(() => {
    for (const s of SIDES) {
      const svg = sheets[s]?.svg;
      const g = geometry.current[s];
      if (svg && g) light(svg, g, focus.length > 0 ? focus : pending ? changed[s] : []);
    }
  }, [sheets, focus, pending, changed, measured]);

  const center = () => ({ x: size().width / 2, y: size().height / 2 });
  const zoom = (factor: number, at = center()) => {
    setView("own");
    camera.fly(zoomAt(camera.state.current.goal, factor, at.x, at.y));
  };
  const pan = (dx: number, dy: number) => {
    setView("own");
    const g = camera.state.current.goal;
    camera.fly({ s: g.s, x: g.x + dx, y: g.y + dy });
  };
  const toggleWhole = () => {
    const next = view === "content" ? "whole" : "content";
    setView(next);
    camera.fly(next === "whole" ? HOME : contentCamera());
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
  }, []);

  // 拖动 1:1 跟手，松手带着原来的速度滑一段；按下即停住正在飞的镜头
  const drag = useRef<{
    id: number;
    x: number;
    y: number;
    from: Camera;
    moved: boolean;
    trail: { x: number; y: number; t: number }[];
  } | null>(null);
  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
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
  const onPointerMove = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.hypot(dx, dy) < 4) return;
    if (!d.moved) {
      d.moved = true;
      camera.moving(true);
      setView("own");
    }
    camera.jump({ s: d.from.s, x: d.from.x + dx, y: d.from.y + dy });
    d.trail.push({ x: e.clientX, y: e.clientY, t: e.timeStamp });
    while (d.trail.length > 2 && e.timeStamp - (d.trail[0]?.t ?? 0) > 100) d.trail.shift();
  };
  const onPointerUp = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    drag.current = null;
    if (!d.moved) {
      // 没拖动就是点：点中器件看它，点空白不看了。指针被画布捕获了，按坐标找点中的东西
      const hit = document.elementFromPoint(e.clientX, e.clientY)?.closest("[data-ref]");
      const ref = hit?.getAttribute("data-ref");
      const { show, focus: current } = useSheetFocus.getState();
      if (ref) show([ref]);
      else if (current.length > 0) show([]);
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
      "0": () => {
        setView("content");
        camera.fly(contentCamera());
      },
      Escape: () => useSheetFocus.getState().show([]),
    };
    const run = action[e.key];
    if (!run) return;
    e.preventDefault();
    e.stopPropagation();
    run();
  };

  const big = (sheet?.svg?.getElementsByTagName("*").length ?? 0) > BIG;
  const only = focus.length === 1 ? sheet?.parts.get(focus[0] as string) : undefined;
  const about = only
    ? evidence.filter((e) => splitRefs(e.subject, new Set([only.ref])).some((p) => typeof p !== "string"))
    : [];
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 画布本身可拖可缩放，键盘操作在里面那个可聚焦的区域上
    <div
      ref={canvas}
      className={styles.canvas}
      data-focus={focus.length > 0 || undefined}
      data-big={big || undefined}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      onDoubleClick={(e) => {
        if ((e.target as Element).closest("button, aside")) return;
        const r = e.currentTarget.getBoundingClientRect();
        zoom(2, { x: e.clientX - r.left, y: e.clientY - r.top });
      }}
    >
      {/* biome-ignore lint/a11y/useSemanticElements: 这是可操作的图，不是一组表单控件 */}
      <div
        className={styles.viewport}
        role="group"
        aria-label={`原理图（${side === "before" ? "改前" : "改后"}）。方向键移动，加号减号缩放，0 回到器件区`}
        tabIndex={active ? 0 : -1}
        onKeyDown={onKeyDown}
      >
        <div ref={world} className={styles.world}>
          {SIDES.map((s) => {
            const each = sheets[s];
            if (!each) return null;
            return (
              <div
                // 换了一张图就换一个容器，旧的内联节点随它一起走
                key={`${s}-${each.src?.length ?? 0}`}
                ref={(el) => {
                  layers.current[s] = el;
                }}
                className={styles.layer}
                data-side={s}
                data-shown={s === side || undefined}
              >
                {!each.svg && each.src && (
                  <img
                    className={styles.flat}
                    src={each.src}
                    alt={`原理图（${s === "before" ? "改前" : "改后"}）`}
                    draggable={false}
                  />
                )}
              </div>
            );
          })}
        </div>
      </div>
      {sheet?.flat && <p className={styles.note}>这张图没能安全地做成可点选的图，按图片显示。</p>}
      {only && (
        <aside className={styles.part} aria-label={`器件 ${only.ref}`}>
          <h3>
            {only.ref}
            {only.value && <span>{only.value}</span>}
          </h3>
          <p>{only.pins} 个引脚</p>
          {about.map((e) => (
            <p key={e.id} className={styles.about}>
              <Mark kind={evidenceMark(e)} />
              {e.subject}
            </p>
          ))}
        </aside>
      )}
      <div className={styles.zoom} inert={!active}>
        <button type="button" aria-label="缩小" onClick={() => zoom(1 / 1.4)}>
          −
        </button>
        <button type="button" aria-label="放大" onClick={() => zoom(1.4)}>
          +
        </button>
        <button type="button" onClick={toggleWhole}>
          {view === "content" ? "看整张图" : "回到器件区"}
        </button>
      </div>
    </div>
  );
}
