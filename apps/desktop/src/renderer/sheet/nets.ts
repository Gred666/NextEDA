/**
 * 按导出图的几何认每只引脚接到哪个网络。说错比不说糟，所以只说图上证明得了的：
 * 一段连在一起的导线上恰好有一个名字才算它的网络；接没接上分不清的（线头搭在别的线中间却没有节点、名字落在交叉点上）整段不说。
 * 和点灯用的 leads.ts 分开：那边多亮一根线不要紧，这边多连一根线就是说错。
 */
import { distance, type Point } from "./leads";
import type { SheetPart } from "./model";

export interface Drawing {
  /** 每根导线的点列 */
  wires: Point[][];
  /** 每个位号的引脚：`at` 是接线的那一头，`no` 是图上写的引脚号（阻容这类图上不写），`nc` 是打了非连接叉 */
  pins: Map<string, { no?: string; at: Point; nc?: boolean }[]>;
  /** 电源、地和网络端口符号。地符号图上不写名字，只认形状 */
  flags: { name?: string; ground?: boolean; at: Point }[];
  /** 导线上的网络名。`wire` 是导出图里排在它前面的那根导线：嘉立创把名字写在自己那根线后面 */
  labels: { name: string; at: Point; wire?: number }[];
  /** 节点圆点 */
  dots: Point[];
}

export interface PinNet {
  no?: string;
  /** 说不准就没有 */
  net?: string;
  /** 图上画明了悬空 */
  open?: true;
}

export const GROUND = "地";

/** 点落在线上：导出图的坐标是整数或一两位小数，名字的锚点正好在线上 */
const ON = 0.5;
const same = (a: Point, b: Point) => Math.hypot(a[0] - b[0], a[1] - b[1]) <= ON;

const touches = (wire: readonly Point[], p: Point) => {
  for (let i = 1; i < wire.length; i++)
    if (distance(p, wire[i - 1] as Point, wire[i] as Point) <= ON) return true;
  return false;
};

/** 按格子找附近的东西：上千个器件的图两两比要几秒。`add` 一段线段（两头相同就是一个点），`at` 取某点所在格里的 */
function grid() {
  const CELL = 20;
  const cells = new Map<string, Set<number>>();
  const cell = (v: number) => Math.floor(v / CELL);
  return {
    add(id: number, [ax, ay]: Point, [bx, by]: Point = [ax, ay]) {
      for (let x = cell(Math.min(ax, bx) - ON); x <= cell(Math.max(ax, bx) + ON); x++)
        for (let y = cell(Math.min(ay, by) - ON); y <= cell(Math.max(ay, by) + ON); y++) {
          const key = `${x},${y}`;
          cells.set(key, (cells.get(key) ?? new Set()).add(id));
        }
    },
    at: ([x, y]: Point): number[] => [...(cells.get(`${cell(x)},${cell(y)}`) ?? [])],
  };
}

export function pinNets({ wires, pins, flags, labels, dots }: Drawing): Map<string, PinNet[]> {
  const terminals = [...[...pins.values()].flat(), ...flags].map((t) => t.at);
  // 节点：导线在前，引脚和符号的接线头在后
  const parent = Array.from({ length: wires.length + terminals.length }, (_, i) => i);
  const find = (i: number): number => {
    let at = i;
    while (parent[at] !== at) at = parent[at] = parent[parent[at] as number] as number;
    return at;
  };
  const join = (a: number, b: number) => {
    parent[find(a)] = find(b);
  };
  /** 接没接上分不清的节点 */
  const doubtful: number[] = [];
  const lines = grid();
  wires.forEach((wire, i) => {
    for (let n = 1; n < wire.length; n++) lines.add(i, wire[n - 1] as Point, wire[n] as Point);
  });
  const through = (p: Point) => lines.at(p).filter((i) => touches(wires[i] as Point[], p));
  const dotGrid = grid();
  dots.forEach((dot, i) => {
    dotGrid.add(i, dot);
  });
  const dotted = (p: Point) => dotGrid.at(p).some((i) => same(dots[i] as Point, p));
  const end = (p: Point, node: number) => {
    for (const i of through(p)) {
      if (i === node) continue;
      const wire = wires[i] as Point[];
      if (same(wire[0] as Point, p) || same(wire.at(-1) as Point, p) || dotted(p)) join(node, i);
      else doubtful.push(node, i);
    }
  };
  wires.forEach((wire, i) => {
    if (wire.length === 0) return;
    end(wire[0] as Point, i);
    if (wire.length > 1) end(wire.at(-1) as Point, i);
  });
  const placed = grid();
  terminals.forEach((p, i) => {
    const node = wires.length + i;
    end(p, node);
    for (const j of placed.at(p)) if (same(p, terminals[j] as Point)) join(node, wires.length + j);
    placed.add(i, p);
  });
  for (const dot of dots) {
    const on = through(dot);
    for (const i of on) join(i, on[0] as number);
  }

  const names = new Map<number, { named: Set<string>; ground: boolean }>();
  const of = (node: number) => {
    const root = find(node);
    let entry = names.get(root);
    if (!entry) {
      entry = { named: new Set(), ground: false };
      names.set(root, entry);
    }
    return entry;
  };
  for (const label of labels) {
    const on = through(label.at);
    // 名字被拖到别的线上：落在哪根和跟着哪根对不上，两边都不说
    const own = label.wire === undefined || on.length === 0 ? [] : [label.wire];
    if (new Set([...on, ...own].map(find)).size > 1) doubtful.push(...on, ...own);
    else if (on[0] !== undefined) of(on[0]).named.add(label.name);
  }
  const firstFlag = wires.length + terminals.length - flags.length;
  flags.forEach((flag, i) => {
    const entry = of(firstFlag + i);
    if (flag.name) entry.named.add(flag.name);
    if (flag.ground) entry.ground = true;
  });
  const unsure = new Set(doubtful.map(find));
  const size = new Map<number, number>();
  for (let i = 0; i < parent.length; i++) size.set(find(i), (size.get(find(i)) ?? 0) + 1);

  const netOf = (node: number, nc: boolean): Pick<PinNet, "net" | "open"> => {
    const root = find(node);
    if (unsure.has(root)) return {};
    const { named, ground } = of(node);
    // 打了叉又接着东西，两样对不上
    if (nc) return size.get(root) === 1 ? { open: true } : {};
    const [name, other] = named;
    if (other !== undefined) return {};
    if (name === undefined) return ground ? { net: GROUND } : {};
    return ground && !/GND/i.test(name) ? {} : { net: name };
  };

  let node = wires.length;
  return new Map(
    [...pins].map(([ref, list]) => {
      const numbered = new Map<string, PinNet>();
      const plain: PinNet[] = [];
      for (const pin of list) {
        const found: PinNet = { ...(pin.no ? { no: pin.no } : {}), ...netOf(node++, pin.nc === true) };
        if (!pin.no) {
          plain.push(found);
          continue;
        }
        // 几个单元里画了同号引脚：说的不一样就不说
        const known = numbered.get(pin.no);
        if (!known) numbered.set(pin.no, found);
        else if (known.net !== found.net || known.open !== found.open) numbered.set(pin.no, { no: pin.no });
      }
      return [ref, [...numbered.values(), ...plain]];
    }),
  );
}

/** 元素自己坐标里的点换到整张图的坐标 */
type ToRoot = (svg: SVGSVGElement, el: Element) => (x: number, y: number) => Point;

/** 引脚号写在引脚线旁边，离线不超过这么远；引脚名在线的里侧，更远 */
const BESIDE = 3;
const FURNITURE =
  'g[c_partid="part"], g[c_partid="netflag"], g[c_partid="netport"], g[c_partid="sheet"], g[c_partid="table"], defs, [data-overlay]';

/** 从画好的嘉立创导出图里读出认网络要的东西。要有排版引擎（`getPointAtLength`） */
export function readDrawing(
  svg: SVGSVGElement,
  parts: ReadonlyMap<string, SheetPart>,
  toRoot: ToRoot,
): Drawing {
  const all = <T extends Element>(selector: string) =>
    [...svg.querySelectorAll<T>(selector)].filter((el) => !el.closest("[data-overlay]"));
  const free = <T extends Element>(selector: string) =>
    all<T>(selector).filter((el) => !el.closest(FURNITURE));
  const anchor = (el: Element, x = "x", y = "y") =>
    toRoot(svg, el)(Number(el.getAttribute(x)), Number(el.getAttribute(y)));
  const textOf = (el: Element | null) => el?.textContent?.trim() ?? "";
  /** 引脚线的两头（自己坐标里的）和换到整张图的办法；起点是接线的那头 */
  const ends = (pin: Element) => {
    const path = pin.querySelector<SVGPathElement>(":scope > path");
    if (!path) return undefined;
    const at = (length: number): Point => {
      const p = path.getPointAtLength(length);
      return [p.x, p.y];
    };
    const to = toRoot(svg, path);
    const line: [Point, Point] = [at(0), at(path.getTotalLength())];
    return { line, start: to(...line[0]), to };
  };
  const pinsOf = (group: Element) =>
    [...group.querySelectorAll(':scope > g[c_partid="part_pin"]')].flatMap((pin) => {
      const found = ends(pin);
      if (!found) return [];
      // 文字和引脚线同一套坐标；它的旋转绕着锚点转，锚点不动
      const numbers = [...pin.querySelectorAll(":scope > text")].filter(
        (t) => distance([Number(t.getAttribute("x")), Number(t.getAttribute("y"))], ...found.line) <= BESIDE,
      );
      const no = numbers.length === 1 ? textOf(numbers[0] as Element) : "";
      const nc = pin.querySelector('[c_partid="noconnect"]') !== null;
      return [{ at: found.start, ...(no ? { no } : {}), ...(nc ? { nc } : {}) }];
    });
  const wires = all<SVGPolylineElement>('polyline[c_partid="wire"]');
  const order = new Map<Element, number>(wires.map((el, i) => [el, i]));
  /** 同一层里排在它前面最近的导线 */
  const ownWire = (el: Element): number | undefined => {
    let at = el.previousElementSibling;
    while (at && !order.has(at)) at = at.previousElementSibling;
    return at ? order.get(at) : undefined;
  };
  return {
    pins: new Map([...parts.values()].map((p) => [p.ref, p.groups.flatMap(pinsOf)])),
    wires: wires.map((el) => {
      const to = toRoot(svg, el);
      return [...el.points].map((p) => to(p.x, p.y));
    }),
    flags: all('g[c_partid="netflag"], g[c_partid="netport"]').flatMap((group) => {
      const pin = group.querySelector(':scope > g[c_partid="part_pin"]');
      const found = pin && ends(pin);
      if (!found) return [];
      const name = textOf(group.querySelector("text"));
      const bars = [...group.querySelectorAll<SVGPolylineElement>("polyline")].map((el) => {
        const to = toRoot(svg, el);
        return [...el.points].map((p) => to(p.x, p.y));
      });
      const line: [Point, Point] = [found.start, found.to(...found.line[1])];
      return [{ at: found.start, ...(name ? { name } : { ground: isGround(line, bars) }) }];
    }),
    labels: free<SVGTextElement>("text:not([c_partid])").flatMap((el) => {
      const name = textOf(el);
      const wire = ownWire(el);
      return name ? [{ name, at: anchor(el), ...(wire === undefined ? {} : { wire }) }] : [];
    }),
    dots: free("circle").map((el) => anchor(el, "cx", "cy")),
  };
}

/** 地符号：至少三根和引脚垂直的横线，越远越短 */
export function isGround([from, to]: [Point, Point], bars: readonly Point[][]): boolean {
  const dx = to[0] - from[0];
  const dy = to[1] - from[1];
  if ((dx === 0 && dy === 0) || bars.length < 3 || bars.some((bar) => bar.length !== 2)) return false;
  const found = bars.map((bar) => {
    const [a, b] = bar as [Point, Point];
    return {
      flat: Math.abs((b[0] - a[0]) * dx + (b[1] - a[1]) * dy) < ON,
      far: (a[0] - from[0]) * dx + (a[1] - from[1]) * dy,
      long: Math.hypot(b[0] - a[0], b[1] - a[1]),
    };
  });
  found.sort((a, b) => a.far - b.far);
  return found.every((bar, i) => bar.flat && (i === 0 || bar.long < (found[i - 1]?.long ?? 0)));
}
