/** 量内联 SVG 里的元素：单位是整张图的坐标，所以量一次就够，镜头怎么动都不变 */
import type { Box } from "./camera";
import type { Point } from "./leads";

export const SVG_NS = "http://www.w3.org/2000/svg";

export function shape(tag: "g" | "rect", attrs: Record<string, string>): SVGElement {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
}

/** 元素在整张图坐标里的框（自己或祖先带 `transform` 的也算对） */
export function boxOf(svg: SVGSVGElement, el: Element): Box {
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
export const solid = (b: Box) => b.width > 0 || b.height > 0;

/** 元素自己坐标里的点换到整张图的坐标 */
export function toRoot(svg: SVGSVGElement, el: Element): (x: number, y: number) => Point {
  const root = svg.getScreenCTM();
  const own = (el as SVGGraphicsElement).getScreenCTM();
  if (!root || !own || root.a * root.d - root.b * root.c === 0) return (x, y) => [x, y];
  const m = root.inverse().multiply(own);
  return (x, y) => [m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f];
}

/** 让这一帧画出去再接着干活；窗口不可见时 `requestAnimationFrame` 不走，用定时器兜底 */
export const painted = () =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, 100);
    requestAnimationFrame(() =>
      setTimeout(() => {
        clearTimeout(timer);
        resolve();
      }, 0),
    );
  });
