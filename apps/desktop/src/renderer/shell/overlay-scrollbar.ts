// 全应用的滚动条：盖在内容上的滑块，不占宽度，所以内容超不超高都不挪位（design/设计.md「手感」）。
// 原生滚动条在 tokens.css 里整个关掉；滚轮、键盘、触控板仍是浏览器自己的滚动。任何能滚的元素都自动有，不用逐个接。
import { thumbGeometry } from "./scroll-thumb";

/** 停多久淡出 */
const HIDE_AFTER = 1000;
/** 指针离右（下）边多近时露出来 */
const NEAR = 16;
/** 滑块元素的宽（可抓的范围），看得见的部分由 tokens.css 里的透明边收窄 */
const HIT = 11;

type Axis = "y" | "x";

function scrolls(el: Element, axis: Axis): boolean {
  const over = axis === "y" ? el.scrollHeight - el.clientHeight : el.scrollWidth - el.clientWidth;
  if (over < 1) return false;
  const flow = getComputedStyle(el)[axis === "y" ? "overflowY" : "overflowX"];
  // textarea 不写 overflow 也会滚
  return flow === "auto" || flow === "scroll" || (el.tagName === "TEXTAREA" && flow !== "hidden");
}

function createBar(axis: Axis) {
  const thumb = document.createElement("div");
  thumb.className = "scrollThumb";
  thumb.dataset.axis = axis;
  thumb.setAttribute("aria-hidden", "true");
  let target: Element | null = null;
  let timer = 0;
  let frame = 0;
  let drag: { from: number; offset: number; ratio: number } | null = null;

  const hide = () => thumb.removeAttribute("data-on");
  const later = () => {
    clearTimeout(timer);
    timer = window.setTimeout(() => {
      if (drag || thumb.matches(":hover")) later();
      else hide();
    }, HIDE_AFTER);
  };
  const place = () => {
    frame = 0;
    // 切了页、滚动区被收起来了：滑块跟着走
    if (
      !target?.isConnected ||
      !target.checkVisibility({ visibilityProperty: true }) ||
      target.clientWidth < 2
    )
      return hide();
    const view = axis === "y" ? target.clientHeight : target.clientWidth;
    const content = axis === "y" ? target.scrollHeight : target.scrollWidth;
    const g = thumbGeometry(view, content, axis === "y" ? target.scrollTop : target.scrollLeft);
    if (!g) return hide();
    const box = target.getBoundingClientRect();
    const left = box.left + target.clientLeft;
    const top = box.top + target.clientTop;
    const s = thumb.style;
    s.left = `${axis === "y" ? left + target.clientWidth - HIT : left + g.start}px`;
    s.top = `${axis === "y" ? top + g.start : top + target.clientHeight - HIT}px`;
    s.width = `${axis === "y" ? HIT : g.size}px`;
    s.height = `${axis === "y" ? g.size : HIT}px`;
    thumb.setAttribute("data-on", "");
  };
  // 滚动区换了尺寸（收起、换页）就重新量
  const resized = new ResizeObserver(() => {
    if (thumb.hasAttribute("data-on")) place();
  });
  const show = (el: Element) => {
    if (el !== target) {
      resized.disconnect();
      resized.observe(el);
    }
    target = el;
    // 弹层和对话框在浏览器的最上层，挂在 body 上会被它们盖住
    const host = el.closest("dialog, [popover]") ?? document.body;
    if (thumb.parentElement !== host) host.append(thumb);
    // 量版面放到下一帧，滚动事件里不读
    if (!frame) frame = requestAnimationFrame(place);
    later();
  };

  thumb.addEventListener("pointerdown", (e) => {
    if (!target || e.button !== 0) return;
    const view = axis === "y" ? target.clientHeight : target.clientWidth;
    const content = axis === "y" ? target.scrollHeight : target.scrollWidth;
    const offset = axis === "y" ? target.scrollTop : target.scrollLeft;
    const g = thumbGeometry(view, content, offset);
    if (!g) return;
    e.preventDefault();
    thumb.setPointerCapture(e.pointerId);
    drag = { from: axis === "y" ? e.clientY : e.clientX, offset, ratio: g.ratio };
  });
  thumb.addEventListener("pointermove", (e) => {
    if (!drag || !target) return;
    const to = drag.offset + ((axis === "y" ? e.clientY : e.clientX) - drag.from) * drag.ratio;
    if (axis === "y") target.scrollTop = to;
    else target.scrollLeft = to;
  });
  thumb.addEventListener("lostpointercapture", () => {
    drag = null;
    later();
  });

  return { thumb, show, hide, axis };
}

export function installScrollbars(): void {
  const bars = [createBar("y"), createBar("x")];
  const last = new WeakMap<Element, { top: number; left: number }>();
  // 点别处、按键多半会换掉眼前的东西：先收起，接着滚自然又出来
  const dismiss = (e: Event) => {
    for (const bar of bars) if (e.target !== bar.thumb) bar.hide();
  };
  document.addEventListener("pointerdown", dismiss, { capture: true, passive: true });
  document.addEventListener("keydown", dismiss, { capture: true, passive: true });
  document.addEventListener(
    "scroll",
    (e) => {
      const el = e.target;
      if (!(el instanceof Element)) return;
      // 只亮出这次滚动的那个方向
      const was = last.get(el) ?? { top: 0, left: 0 };
      const now = { top: el.scrollTop, left: el.scrollLeft };
      last.set(el, now);
      for (const bar of bars) {
        const moved = bar.axis === "y" ? now.top !== was.top : now.left !== was.left;
        if (moved && scrolls(el, bar.axis)) bar.show(el);
      }
    },
    { capture: true, passive: true },
  );
  let pointer: PointerEvent | null = null;
  const near = () => {
    const e = pointer;
    pointer = null;
    if (!e || !(e.target instanceof Element)) return;
    for (const bar of bars) {
      for (let el: Element | null = e.target; el; el = el.parentElement) {
        if (!scrolls(el, bar.axis)) continue;
        const box = el.getBoundingClientRect();
        const gap = bar.axis === "y" ? box.right - e.clientX : box.bottom - e.clientY;
        if (gap >= 0 && gap <= NEAR) bar.show(el);
        break;
      }
    }
  };
  document.addEventListener(
    "pointermove",
    (e) => {
      if (!pointer) requestAnimationFrame(near);
      pointer = e;
    },
    { passive: true },
  );
}
