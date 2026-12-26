/**
 * 一个器件“连着的东西”：引脚上的导线（顺着接下去）、导线上的网络名和端点圆点、接在上面的电源和地符号。
 * 变淡时这些和器件一起整段亮着，不用矩形框去切。嘉立创导出图里网络名和圆点是散着的 `<text>`、`<circle>`，靠坐标认。
 */

export type Point = readonly [number, number];

export interface Wiring {
  /** 每根导线的点列 */
  wires: { el: Element; points: Point[] }[];
  /** 散着的网络名和端点圆点：`at` 是它的锚点 */
  marks: { el: Element; at: Point }[];
  /** 电源、地等网络符号：`pins` 是它引脚两端 */
  flags: { el: Element; pins: Point[] }[];
  /** 每个位号的引脚两端 */
  pins: Map<string, Point[]>;
}

/** 同一个点：导出图的坐标是整数或一位小数 */
const key = ([x, y]: Point) => `${Math.round(x)},${Math.round(y)}`;
/** 网络名写在导线上，锚点离线段不超过这么远 */
const NEAR = 2;

export function distance([px, py]: Point, [ax, ay]: Point, [bx, by]: Point): number {
  const dx = bx - ax;
  const dy = by - ay;
  const len = dx * dx + dy * dy;
  const t = len === 0 ? 0 : Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / len));
  return Math.hypot(px - ax - t * dx, py - ay - t * dy);
}

/** 和这几个位号连着的元素（器件本身不在内） */
export function connected(wiring: Wiring, refs: readonly string[]): Element[] {
  const at = new Set(refs.flatMap((ref) => (wiring.pins.get(ref) ?? []).map(key)));
  if (at.size === 0) return [];
  const ends = new Map<string, number[]>();
  wiring.wires.forEach((wire, i) => {
    for (const point of [wire.points[0], wire.points.at(-1)]) {
      if (!point) continue;
      const list = ends.get(key(point));
      if (list) list.push(i);
      else ends.set(key(point), [i]);
    }
  });
  // 从引脚出发顺着导线走
  const reached = new Set<number>();
  const queue = [...at];
  for (let next = queue.pop(); next !== undefined; next = queue.pop()) {
    for (const i of ends.get(next) ?? []) {
      if (reached.has(i)) continue;
      reached.add(i);
      for (const point of wiring.wires[i]?.points ?? []) {
        if (at.has(key(point))) continue;
        at.add(key(point));
        queue.push(key(point));
      }
    }
  }
  const lit = [...reached].map((i) => wiring.wires[i] as Wiring["wires"][number]);
  const segments = lit.flatMap((w) => w.points.slice(1).map((b, i) => [w.points[i] as Point, b] as const));
  return [
    ...lit.map((w) => w.el),
    ...wiring.flags.filter((f) => f.pins.some((p) => at.has(key(p)))).map((f) => f.el),
    ...wiring.marks
      .filter((m) => at.has(key(m.at)) || segments.some(([a, b]) => distance(m.at, a, b) <= NEAR))
      .map((m) => m.el),
  ];
}
