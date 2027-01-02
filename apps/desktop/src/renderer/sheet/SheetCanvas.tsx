import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { BoardEvidence, DiffImage } from "../../shared/agent-protocol";
import { imageSrc } from "../chat/DecisionCard";
import { aimAt, type Box, type Camera, HOME, union } from "./camera";
import { useSheetFocus } from "./focus";
import { connected, type Point, type Wiring } from "./leads";
import { changedRefs, readParts, type SheetPart } from "./model";
import { type PinNet, pinNets, readDrawing } from "./nets";
import { PartCard } from "./PartCard";
import { usePanZoom } from "./pan-zoom";
import { NAMED_PINS } from "./pointing";
import styles from "./Sheet.module.css";
import { sanitizeSheet } from "./sanitize";
import { boxOf, painted, SVG_NS, shape, solid, toRoot } from "./svg-box";

export type Side = "before" | "after";
const SIDES: readonly Side[] = ["before", "after"];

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

/** 这么大的 base64 要净化上百毫秒以上：先写一句「正在准备图纸」再动手 */
const SLOW_BYTES = 400_000;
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
  kept = false,
  listed = false,
  caveat,
}: {
  before: DiffImage | undefined;
  after: DiffImage | undefined;
  side: Side;
  /** 还在等用户决定：没有别的要看时，改动处原样、其余变淡 */
  pending: boolean;
  /** 工程里现成的图，不分改前改后 */
  kept?: boolean | undefined;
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
  const nameOf = (s: Side) => (kept ? "原理图" : `原理图（${s === "before" ? "改前" : "改后"}）`);
  const layers = useRef<Record<Side, HTMLDivElement | null>>({ before: null, after: null });
  const geometry = useRef<Partial<Record<Side, Geometry>>>({});
  const [measured, setMeasured] = useState(0);
  const focus = useSheetFocus((s) => s.focus);
  const asked = useSheetFocus((s) => s.asked);
  /** 镜头停在默认位置（器件区）、整张图还是正看着的器件上；用户自己动过就都不是 */
  const [view, setView] = useState<"content" | "whole" | "focus" | "own">("content");
  /** 图框和标题栏平时不画，「看整张图」时才画 */
  const [framed, setFramed] = useState(false);
  const [veiled, setVeiled] = useState(false);
  const viewRef = useRef(view);
  viewRef.current = view;
  const { camera, zoom, onKeyDown, gestures } = usePanZoom(canvas, world, {
    moved: () => setView("own"),
    home: () => {
      setView("content");
      setFramed(false);
      camera.fly(contentCamera());
    },
    // 点中器件看它，点空白不看了
    picked: (at) => {
      const ref = at?.closest("[data-ref]")?.getAttribute("data-ref");
      const { show, focus: current } = useSheetFocus.getState();
      if (ref) show([ref]);
      else if (current.length > 0) show([]);
    },
    left: () => useSheetFocus.getState().show([]),
  });

  const changed = useMemo(() => {
    const b = sheets.before;
    const a = sheets.after;
    return b?.svg && a?.svg ? changedRefs(b.parts, a.parts) : { before: [], after: [] };
  }, [sheets]);

  useEffect(() => {
    useSheetFocus
      .getState()
      .setRefs(
        "sheet",
        new Set([...(sheets.before?.parts.keys() ?? []), ...(sheets.after?.parts.keys() ?? [])]),
      );
    return () => useSheetFocus.getState().setRefs("sheet", new Set());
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

  /** 器件区的默认镜头 */
  const contentCamera = useCallback((): Camera => {
    const g = geometry.current[side] ?? geometry.current.after ?? geometry.current.before;
    return g?.content ? aimAt(g.content, g.viewBox, size(), { fill: 0.94, toggled }) : HOME;
  }, [side, size, toggled]);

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
      return aimAt(box, g.viewBox, size(), {
        fill: 0.6,
        most: Math.max(2.4, home.s * 2.2),
        toggled,
        card: refs.length === 1 && !listed ? CARD : 0,
      });
    },
    [contentCamera, side, size, toggled, listed],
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
      "sheet",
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
    return () => useSheetFocus.getState().setPointing("sheet", null);
  }, [sheets, focus, measured, side, caveat]);

  const toggleWhole = () => {
    const next = view === "content" ? "whole" : "content";
    setView(next);
    setFramed(next === "whole");
    camera.fly(next === "whole" ? HOME : contentCamera());
  };

  const big = (sheet?.svg?.getElementsByTagName("*").length ?? 0) > BIG;
  const only = focus.length === 1 ? sheet?.parts.get(focus[0] as string) : undefined;
  return (
    <div
      ref={canvas}
      className={styles.canvas}
      data-veiled={veiled || undefined}
      data-framed={framed || undefined}
      data-big={big || undefined}
      {...gestures}
    >
      {/* biome-ignore lint/a11y/useSemanticElements: 这是可操作的图，不是一组表单控件 */}
      <div
        className={styles.viewport}
        role="group"
        aria-label={`${nameOf(side)}。方向键移动，加号减号缩放，0 回到器件区`}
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
                  <img className={styles.flat} src={each.src} alt={nameOf(s)} draggable={false} />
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
        <PartCard name={only.ref} value={only.value} pins={only.pins} evidence={evidence} />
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
