import { type CSSProperties, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { BoardEvidence } from "../../shared/agent-protocol";
import { aimAt, type Box, type Camera, HOME, toView, union } from "../sheet/camera";
import { useSheetFocus } from "../sheet/focus";
import { PartCard } from "../sheet/PartCard";
import { usePanZoom } from "../sheet/pan-zoom";
import sheet from "../sheet/Sheet.module.css";
import { shape } from "../sheet/svg-box";
import styles from "./Board.module.css";
import { type Layer, type Picture, partBoxes } from "./picture";

/** 器件框往外放一点，小电阻也点得中、框得住（毫米） */
const ROOM = 0.25;
/** 底下的图层开关占的高度 */
const LEGEND = 44;

/** 板子的一张图，缩放、拖动、点器件和原理图同一套。图层开关在左下角，没有分层的图就没有 */
export function BoardCanvas({
  picture,
  name,
  active,
  toggled,
  plain,
  values,
  evidence,
}: {
  picture: Picture;
  name: string;
  active: boolean;
  /** 上方浮着「正面 / 背面」 */
  toggled: boolean;
  /** 底下不铺点阵 */
  plain?: boolean;
  /** 位号对应的值或型号 */
  values: ReadonlyMap<string, string>;
  evidence: readonly BoardEvidence[];
}) {
  const canvas = useRef<HTMLDivElement>(null);
  const world = useRef<HTMLDivElement>(null);
  const layer = useRef<HTMLDivElement>(null);
  const frames = useRef<HTMLDivElement>(null);
  const boxes = useRef<ReadonlyMap<string, Box>>(new Map());
  const focus = useSheetFocus((s) => s.focus);
  const asked = useSheetFocus((s) => s.asked);
  const [view, setView] = useState<"home" | "focus" | "own">("home");
  const viewRef = useRef(view);
  viewRef.current = view;
  const picked = focus.filter((ref) => picture.refs.has(ref));

  const size = useCallback(
    () => ({ width: canvas.current?.clientWidth ?? 0, height: canvas.current?.clientHeight ?? 0 }),
    [],
  );
  const viewBox = useCallback((): Box => {
    const { x, y, width, height } = picture.svg.viewBox.baseVal;
    return { x, y, width, height };
  }, [picture]);
  const homeCamera = useCallback(
    () => aimAt(viewBox(), viewBox(), size(), { fill: 0.94, toggled }),
    [viewBox, size, toggled],
  );
  const focusCamera = useCallback(
    (refs: readonly string[]): Camera | null => {
      const around = union(refs.flatMap((ref) => boxes.current.get(ref) ?? []));
      if (!around) return null;
      // 放大到看得清就够：再大就看不出它在板子的哪里了
      const most = Math.max(2.4, homeCamera().s * 2.2);
      return aimAt(around, viewBox(), size(), { fill: 0.5, most, toggled, card: LEGEND });
    },
    [homeCamera, viewBox, size, toggled],
  );

  /** 选中框不跟着图放大，线总是那么细：每画一帧按镜头摆一次 */
  const place = useCallback(
    (cam: Camera) => {
      const [all, view] = [viewBox(), size()];
      for (const el of frames.current?.children ?? []) {
        const { style, dataset } = el as HTMLElement;
        const box = boxes.current.get(dataset.frame ?? "");
        style.display = box ? "" : "none";
        if (!box) continue;
        const b = toView(
          { x: box.x - ROOM, y: box.y - ROOM, width: box.width + 2 * ROOM, height: box.height + 2 * ROOM },
          all,
          view,
        );
        style.transform = `translate(${b.x * cam.s + cam.x}px, ${b.y * cam.s + cam.y}px)`;
        style.width = `${b.width * cam.s}px`;
        style.height = `${b.height * cam.s}px`;
      }
    },
    [viewBox, size],
  );
  const { camera, zoom, onKeyDown, gestures } = usePanZoom(canvas, world, {
    moved: () => setView("own"),
    home: () => {
      setView("home");
      camera.fly(homeCamera());
    },
    picked: (at) => {
      const ref = at?.closest("[data-ref]")?.getAttribute("data-ref");
      const { show, focus: current } = useSheetFocus.getState();
      if (ref) show([ref], true);
      else if (current.length > 0) show([], true);
    },
    left: () => useSheetFocus.getState().show([], true),
    painted: place,
  });

  // 放进页面、量好器件框、盖上点得中的透明块。大的在下面，压在模组底下的小件才点得到
  useLayoutEffect(() => {
    const { svg } = picture;
    layer.current?.replaceChildren(svg);
    boxes.current = partBoxes(picture);
    svg.querySelector("[data-overlay]")?.remove();
    const overlay = shape("g", { "data-overlay": "" });
    for (const [ref, b] of [...boxes.current].sort(
      (a, z) => z[1].width * z[1].height - a[1].width * a[1].height,
    )) {
      overlay.append(
        shape("rect", {
          class: sheet.spot ?? "",
          "data-ref": ref,
          x: String(b.x - ROOM),
          y: String(b.y - ROOM),
          width: String(b.width + 2 * ROOM),
          height: String(b.height + 2 * ROOM),
        }),
      );
    }
    svg.append(overlay);
  }, [picture]);

  // 打开时、换了图、窗口改大小：重新对准（用户动过镜头就不抢）
  // biome-ignore lint/correctness/useExhaustiveDependencies: picture 变了要重新摆
  useEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const settle = () => {
      const { width, height } = size();
      if (width <= 0 || height <= 0) return;
      // 写死像素的原因和原理图一样（docs/PITFALLS/desktop.md）
      picture.svg.setAttribute("width", String(width));
      picture.svg.setAttribute("height", String(height));
      const at = viewRef.current;
      if (at === "home") camera.jump(homeCamera());
      else if (at === "focus") camera.jump(focusCamera(useSheetFocus.getState().focus) ?? HOME);
      else place(camera.state.current.cam);
    };
    settle();
    const observer = new ResizeObserver(settle);
    observer.observe(el);
    return () => observer.disconnect();
  }, [picture, homeCamera, focusCamera, place, size]);

  // 有人点了位号：镜头滑过去；不看了就回到整块板子
  const seen = useRef<number | null>(null);
  useEffect(() => {
    if (seen.current === asked) return;
    const first = seen.current === null;
    seen.current = asked;
    const target = focusCamera(focus);
    if (target) {
      setView("focus");
      if (first) camera.jump(target);
      else camera.fly(target);
    } else if (!first && focus.length === 0) {
      setView("home");
      camera.fly(homeCamera());
    }
  }, [asked, focus, focusCamera, homeCamera, camera.fly, camera.jump]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 选中的换了，框要重新摆
  useLayoutEffect(() => place(camera.state.current.cam), [picked.join(), picture, place]);

  const only = focus.length === 1 ? picked[0] : undefined;
  return (
    <div ref={canvas} className={`${sheet.canvas} ${plain ? styles.plain : ""}`} {...gestures}>
      {/* biome-ignore lint/a11y/useSemanticElements: 这是可操作的图，不是一组表单控件 */}
      <div
        className={sheet.viewport}
        role="group"
        aria-label={`${name}。方向键移动，加号减号缩放，0 看整块板子`}
        tabIndex={active ? 0 : -1}
        onKeyDown={onKeyDown}
      >
        <div ref={world} className={sheet.world}>
          <div ref={layer} className={`${sheet.layer} ${styles.board}`} data-shown />
        </div>
      </div>
      <div ref={frames} className={styles.frames} aria-hidden="true">
        {picked.map((ref) => (
          <i key={ref} data-frame={ref} />
        ))}
      </div>
      <div className={styles.corner}>
        {only && <PartCard name={only} value={values.get(only)} evidence={evidence} />}
        {picture.layers.length > 0 && <Layers layers={picture.layers} />}
      </div>
      <div className={sheet.zoom}>
        <button type="button" aria-label="缩小" onClick={() => zoom(1 / 1.4)}>
          −
        </button>
        <button type="button" aria-label="放大" onClick={() => zoom(1.4)}>
          +
        </button>
        <button
          type="button"
          onClick={() => {
            setView("home");
            camera.fly(homeCamera());
          }}
        >
          看整块板子
        </button>
      </div>
    </div>
  );
}

/** 图层开关。关过的、开过的按层记着，板子重新画了也照旧 */
function Layers({ layers }: { layers: readonly Layer[] }) {
  const [set, change] = useState<Record<string, boolean>>({});
  const [all, setAll] = useState(false);
  const shown = (layer: Layer) => set[layer.key] ?? layer.shown;
  useLayoutEffect(() => {
    for (const layer of layers) {
      const on = set[layer.key] ?? layer.shown;
      for (const group of layer.groups) {
        if (on) group.removeAttribute("display");
        else group.setAttribute("display", "none");
      }
    }
  }, [layers, set]);
  return (
    // biome-ignore lint/a11y/useSemanticElements: 一组开关，不是表单
    <div className={styles.layers} role="group" aria-label="图层">
      {layers
        .filter((layer) => all || layer.main)
        .map((layer) => (
          <button
            key={layer.key}
            type="button"
            aria-pressed={shown(layer)}
            style={{ "--layer": layer.color } as CSSProperties}
            onClick={() => change({ ...set, [layer.key]: !shown(layer) })}
          >
            {layer.name}
          </button>
        ))}
      {layers.some((layer) => !layer.main) && (
        <button type="button" className={styles.more} aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? "收起" : "更多图层"}
        </button>
      )}
    </div>
  );
}
