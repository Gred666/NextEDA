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
  type Size,
  springStep,
  toView,
  union,
  zoomAt,
} from "./camera";
import { useSheetFocus } from "./focus";
import { connected, type Point, type Wiring } from "./leads";
import { changedRefs, readParts, type SheetPart } from "./model";
import { type PinNet, pinNets, readDrawing } from "./nets";
import { NAMED_PINS } from "./pointing";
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
  // `Uint8Array.from(atob(…), …)` 在几 MB 上要半秒，按下标填是几十毫秒
  const raw = atob(image.data);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  return new TextDecoder().decode(bytes);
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
  /** 器件和导线、网络名怎么连着：第一次要看器件时才算 */
  wiring: () => Wiring;
  /** 每只引脚接到哪个网络：第一次要说时才算 */
  nets: () => Map<string, PinNet[]>;
}

/** 元素在整张图坐标里的框（自己或祖先带 `transform` 的也算对） */
function boxOf(svg: SVGSVGElement, el: Element): Box {
  const g = el as SVGGraphicsElement;
  const b = g.getBBox();
  const root = svg.getScreenCTM();
  const own = g.getScreenCTM();
  if (!root || !own || root.a * root.d - root.b * root.c === 0) return b;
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
  let wiring: Wiring | undefined;
  let nets: Map<string, PinNet[]> | undefined;
  return {
    viewBox: { x, y, width, height },
    parts,
    content: union([...drawn].map((el) => boxOf(svg, el)).filter(solid)),
    wiring: () => {
      wiring ??= readWiring(svg, sheet.parts);
      return wiring;
    },
    nets: () => {
      nets ??= pinNets(readDrawing(svg, sheet.parts, toRoot));
      return nets;
    },
  };
}

/** 元素自己坐标里的点换到整张图的坐标 */
function toRoot(svg: SVGSVGElement, el: Element): (x: number, y: number) => Point {
  const root = svg.getScreenCTM();
  const own = (el as SVGGraphicsElement).getScreenCTM();
  if (!root || !own || root.a * root.d - root.b * root.c === 0) return (x, y) => [x, y];
  const m = root.inverse().multiply(own);
  return (x, y) => [m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f];
}

function pinEnds(svg: SVGSVGElement, pin: Element): Point[] {
  const path = pin.querySelector<SVGPathElement>("path");
  if (!path) return [];
  const to = toRoot(svg, path);
  return [0, path.getTotalLength()].map((at) => {
    const p = path.getPointAtLength(at);
    return to(p.x, p.y);
  });
}

function readWiring(svg: SVGSVGElement, parts: ReadonlyMap<string, SheetPart>): Wiring {
  const all = <T extends Element>(selector: string) =>
    [...svg.querySelectorAll<T>(selector)].filter((el) => !el.closest("[data-overlay]"));
  const pinsOf = (group: Element) =>
    [...group.querySelectorAll(':scope > g[c_partid="part_pin"]')].flatMap((pin) => pinEnds(svg, pin));
  return {
    pins: new Map([...parts.values()].map((p) => [p.ref, p.groups.flatMap(pinsOf)])),
    wires: all<SVGPolylineElement>('polyline[c_partid="wire"]').map((el) => {
      const to = toRoot(svg, el);
      return { el, points: [...el.points].map((p) => to(p.x, p.y)) };
    }),
    flags: all('g[c_partid="netflag"], g[c_partid="netport"]').map((el) => ({ el, pins: pinsOf(el) })),
    marks: all<SVGElement>("text, circle")
      .filter(
        (el) =>
          !el.closest(
            'g[c_partid="part"], g[c_partid="netflag"], g[c_partid="netport"], g[c_partid="sheet"], defs',
          ),
      )
      .map((el) => {
        const [x, y] = el.localName === "circle" ? ["cx", "cy"] : ["x", "y"];
        return {
          el,
          at: toRoot(svg, el)(Number(el.getAttribute(x as string)), Number(el.getAttribute(y as string))),
        };
      }),
  };
}

function shape(tag: "g" | "rect", attrs: Record<string, string>): SVGElement {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
}

/** 点中器件用的透明块、「其余变淡」的那一层和盖在它上面的亮着的一份，加在图的最上面 */
function addOverlay(svg: SVGSVGElement, geometry: Geometry): void {
  svg.querySelector("[data-overlay]")?.remove();
  const overlay = document.createElementNS(SVG_NS, "g");
  overlay.setAttribute("data-overlay", "");
  const v = geometry.viewBox;
  overlay.append(
    shape("rect", {
      class: styles.veil ?? "",
      "data-veil": "",
      x: String(v.x - v.width * 4),
      y: String(v.y - v.height * 4),
      width: String(v.width * 9),
      height: String(v.height * 9),
    }),
    shape("g", { "data-lit": "", class: styles.lit ?? "" }),
  );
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

/** 复制一份放到变淡层上面，位置和原来一样 */
function raise(svg: SVGSVGElement, el: Element): Element {
  const copy = el.cloneNode(true) as Element;
  for (const node of [copy, ...copy.querySelectorAll("[id]")]) node.removeAttribute("id");
  const root = svg.getScreenCTM();
  const parent = (el.parentElement as unknown as SVGGraphicsElement | null)?.getScreenCTM?.();
  const m = root && parent ? root.inverse().multiply(parent) : null;
  if (!m || m.isIdentity) return copy;
  const holder = document.createElementNS(SVG_NS, "g");
  holder.setAttribute("transform", `matrix(${m.a} ${m.b} ${m.c} ${m.d} ${m.e} ${m.f})`);
  holder.append(copy);
  return holder;
}

/**
 * 除了 `lit` 这几个器件和连着它们的导线、网络名、电源符号，其余盖住。全部器件都要亮时不盖。
 * 返回盖没盖：盖着时画布底下的点阵也撤掉，不然图纸范围里外一半有一半没有。
 */
function light(svg: SVGSVGElement, geometry: Geometry, sheet: Sheet, lit: readonly string[]): boolean {
  const veil = svg.querySelector("[data-veil]");
  const layer = svg.querySelector("[data-lit]");
  if (!veil || !layer) return false;
  const refs = lit.filter((ref) => geometry.parts.has(ref));
  const on = refs.length > 0 && refs.length < geometry.parts.size;
  const show = on
    ? [...refs.flatMap((ref) => sheet.parts.get(ref)?.groups ?? []), ...connected(geometry.wiring(), refs)]
    : [];
  layer.replaceChildren(...show.map((el) => raise(svg, el)));
  veil.classList.toggle(styles.on ?? "on", on);
  return on;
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
/** 这么大的 base64 要净化上百毫秒以上：先写一句「正在准备图纸」再动手 */
const SLOW_BYTES = 400_000;
/** 让这一帧画出去再接着干活；窗口不可见时 `requestAnimationFrame` 不走，用定时器兜底 */
const painted = () =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, 100);
    requestAnimationFrame(() =>
      setTimeout(() => {
        clearTimeout(timer);
        resolve();
      }, 0),
    );
  });

/** 浮在画布上的改前改后和缩放按钮占掉的地方，对准器件时让开（和样式表里的位置一致） */
function insets(view: Size, toggled: boolean): { top: number; bottom: number } {
  return view.width <= 520 ? { top: 92, bottom: 8 } : { top: toggled ? 48 : 8, bottom: 48 };
}
/** 底下浮着器件卡时多让出的高度 */
const CARD = 76;

export function SheetCanvas({
  before,
  after,
  side,
  pending,
  evidence,
  active,
  toggled,
  listed = false,
  caveat,
}: {
  before: DiffImage | undefined;
  after: DiffImage | undefined;
  side: Side;
  /** 还在等用户决定：没有别的要看时，改动处原样、其余变淡 */
  pending: boolean;
  evidence: BoardEvidence[];
  /** 原理图页正开着。没开着时只是被别的页盖住：不给整棵图树加 `inert` 或改可见性（大图上一次样式重算上百毫秒） */
  active: boolean;
  /** 上方浮着「改前 / 改后」 */
  toggled: boolean;
  /** 旁边就有结论清单（检查页）：不盖器件卡片，它说的和清单一样 */
  listed?: boolean;
  /** 这张图和工程可能对不上时的一句话 */
  caveat?: string | undefined;
}) {
  // 图一到手就净化、放进页面并量好（这时可能还没翻到原理图页），翻过来时不用等。
  // 大图要做几百毫秒到几秒：分段做，段间让界面画一帧，期间写「正在准备图纸」
  const [sheets, setSheets] = useState<Record<Side, Sheet | null>>({ before: null, after: null });
  const [preparing, setPreparing] = useState(true);
  const slow = (before?.data.length ?? 0) + (after?.data.length ?? 0) > SLOW_BYTES;
  useEffect(() => {
    let live = true;
    setPreparing(true);
    void (async () => {
      if (slow) await painted();
      if (!live) return;
      const next = { after: build(after), before: null as Sheet | null };
      if (slow) await painted();
      if (!live) return;
      next.before = build(before);
      if (slow) await painted();
      if (live) setSheets(next);
    })();
    return () => {
      live = false;
    };
  }, [before, after, slow]);
  const sheet = sheets[side];
  const canvas = useRef<HTMLDivElement>(null);
  const world = useRef<HTMLDivElement>(null);
  const layers = useRef<Record<Side, HTMLDivElement | null>>({ before: null, after: null });
  const geometry = useRef<Partial<Record<Side, Geometry>>>({});
  const [measured, setMeasured] = useState(0);
  const camera = useCamera(world);
  const focus = useSheetFocus((s) => s.focus);
  const asked = useSheetFocus((s) => s.asked);
  /** 镜头停在默认位置（器件区）、整张图还是正看着的器件上；用户自己动过就都不是 */
  const [view, setView] = useState<"content" | "whole" | "focus" | "own">("content");
  /** 图框和标题栏平时不画，「看整张图」时才画 */
  const [framed, setFramed] = useState(false);
  const [veiled, setVeiled] = useState(false);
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

  useEffect(() => {
    const parts = [...(sheets[side]?.parts.values() ?? [])];
    useSheetFocus.getState().setDrawn(parts.map(({ ref, value }) => ({ ref, ...(value ? { value } : {}) })));
    return () => useSheetFocus.getState().setDrawn([]);
  }, [sheets, side]);

  const size = useCallback(() => {
    const el = canvas.current;
    return { width: el?.clientWidth ?? 0, height: el?.clientHeight ?? 0 };
  }, []);

  /** 图写死像素：宽高是百分比时，页面上别处一动浏览器就把整张图重排一遍（docs/PITFALLS/desktop.md） */
  const fitSheets = useCallback(() => {
    const { width, height } = size();
    if (width <= 0 || height <= 0) return;
    for (const s of SIDES) {
      sheets[s]?.svg?.setAttribute("width", String(width));
      sheets[s]?.svg?.setAttribute("height", String(height));
    }
  }, [sheets, size]);

  useLayoutEffect(() => {
    geometry.current = {};
    fitSheets();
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
    if (sheets.before || sheets.after) setPreparing(false);
  }, [sheets, fitSheets]);

  /** 把图坐标里的框摆进没被按钮占掉的那一块 */
  const aim = useCallback(
    (g: Geometry, box: Box, fill: number, most?: number, card = 0): Camera => {
      const view = size();
      const { top, bottom } = insets(view, toggled);
      const free = { width: view.width, height: view.height - top - bottom - card };
      const cam = frameBox(toView(box, g.viewBox, view), free, fill, most);
      return cam === HOME ? HOME : { ...cam, y: cam.y + top };
    },
    [size, toggled],
  );

  /** 器件区的默认镜头 */
  const contentCamera = useCallback((): Camera => {
    const g = geometry.current[side] ?? geometry.current.after ?? geometry.current.before;
    return g?.content ? aim(g, g.content, 0.94) : HOME;
  }, [side, aim]);

  const focusCamera = useCallback(
    (refs: readonly string[]): Camera | null => {
      const g = geometry.current[side];
      if (!g) return null;
      // 连着的导线和网络名也要进画面
      const around = connected(g.wiring(), refs).map((el) =>
        boxOf((el as SVGElement).ownerSVGElement as SVGSVGElement, el),
      );
      const box = union([...refs.flatMap((r) => g.parts.get(r) ?? []), ...around.filter(solid)]);
      if (!box || refs.every((r) => !g.parts.has(r))) return null;
      const home = contentCamera();
      return aim(g, box, 0.6, Math.max(2.4, home.s * 2.2), refs.length === 1 && !listed ? CARD : 0);
    },
    [contentCamera, side, aim, listed],
  );

  // 打开时和画布改大小时对准器件区（用户动过镜头就不抢）
  // biome-ignore lint/correctness/useExhaustiveDependencies: measured 变了说明几何换了一套
  useEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const settle = () => {
      fitSheets();
      if (viewRef.current === "content") camera.jump(contentCamera());
      else if (viewRef.current === "whole") camera.jump(HOME);
      else if (viewRef.current === "focus") {
        // 窗口改了大小：还对着原来那几个器件
        const cam = focusCamera(useSheetFocus.getState().focus);
        if (cam) camera.jump(cam);
      }
    };
    settle();
    const observer = new ResizeObserver(settle);
    observer.observe(el);
    return () => observer.disconnect();
  }, [measured, focusCamera, fitSheets]);

  // 有人点了位号（对话、图上、物料表）：镜头滑过去；取消了就回器件区
  const seen = useRef(asked);
  useEffect(() => {
    if (seen.current === asked) return;
    seen.current = asked;
    const target = focus.length > 0 ? focusCamera(focus) : null;
    if (target) {
      setView("focus");
      setFramed(false);
      camera.fly(target);
    } else if (focus.length === 0) {
      setView("content");
      setFramed(false);
      camera.fly(contentCamera());
    }
  }, [asked, focus, focusCamera, contentCamera, camera.fly]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: measured 变了要给新图重新盖一层
  useEffect(() => {
    // 只弄看得见的那一面：另一面翻过去时再弄
    const each = sheets[side];
    const g = geometry.current[side];
    if (!each?.svg || !g) return setVeiled(false);
    setVeiled(light(each.svg, g, each, focus.length > 0 ? focus : pending ? changed[side] : []));
  }, [sheets, focus, pending, changed, measured, side]);

  // 正看着的器件连同引脚告诉输入框。另一面才有的器件不说：图上看不见它
  // biome-ignore lint/correctness/useExhaustiveDependencies: measured 变了说明几何换了一套
  useEffect(() => {
    const each = sheets[side];
    const g = geometry.current[side];
    const refs = focus.filter((ref) => each?.parts.has(ref));
    const nets = g && refs.length <= NAMED_PINS && refs.length > 0 ? g.nets() : undefined;
    useSheetFocus.getState().setPointing(
      refs.length === 0
        ? null
        : {
            parts: refs.map((ref) => {
              const value = each?.parts.get(ref)?.value;
              return { ref, ...(value ? { value } : {}), pins: nets?.get(ref) ?? [] };
            }),
            caveat,
          },
    );
    return () => useSheetFocus.getState().setPointing(null);
  }, [sheets, focus, measured, side, caveat]);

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
    setFramed(next === "whole");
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
        setFramed(false);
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
      data-veiled={veiled || undefined}
      data-framed={framed || undefined}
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
      {preparing && (
        <p className={styles.preparing} role="status">
          正在准备图纸
        </p>
      )}
      {sheet?.flat && <p className={styles.note}>这张图没能安全地做成可点选的图，按图片显示。</p>}
      {only && !listed && (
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
