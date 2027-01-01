// 流程图怎么摆（docs/编排流程.md 第 8 节）：位置由先后算出来，不用人摆。分层和同一层谁左谁右交给 dagre，
// 走线照板子的画法自己画：竖着出、45° 拐、竖着进；退回的线走在两侧。
import { Graph, layout as place } from "@dagrejs/dagre";
import type { WorkflowStepPlan } from "../../shared/workflows";

type Step = Pick<WorkflowStepPlan, "id" | "kind" | "needs" | "redo">;
type Point = [x: number, y: number];
type Side = -1 | 1;

export interface Box {
  x: number;
  y: number;
}
export interface Wire {
  from: string;
  to: string;
  d: string;
}
export interface Back {
  /** 没过时从这几步退回，它们合成一条线 */
  from: string[];
  to: string;
  d: string;
  label: string;
  /** 一侧挤了三条以上时不写字，步骤的情况里有 */
  at?: Point;
}
export interface FlowLayout {
  width: number;
  height: number;
  boxes: ReadonlyMap<string, Box>;
  wires: Wire[];
  backs: Back[];
}

export const NODE = { width: 224, height: 96 };
const GAP = { x: 40, y: 76 };
/** 两层之间横着走的线排在哪几道上，离正中多远 */
const RAILS = [0, 8, -8, 16, -16];
/** 退回的线离最靠边的东西多远，一条一道 */
const LANE = { first: 24, step: 16 };
const CORNER = 9;
/** 13 px 的字，一个汉字一格；标签里没有更宽的 */
const CHAR = 13;
const MARGIN = 12;

export function layoutFlow(steps: readonly Step[]): FlowLayout {
  const known = new Map(steps.map((step) => [step.id, step]));
  const before = memoBefore(known);
  const graph = new Graph();
  graph.setGraph({ rankdir: "TB", nodesep: GAP.x, ranksep: GAP.y, edgesep: GAP.x / 2 });
  graph.setDefaultEdgeLabel(() => ({}));
  for (const { id } of steps) graph.setNode(id, { ...NODE });
  // 隔着别的步骤也要等的那些不画：顺着线已经看得出先后，多画一条只会绕
  const links = steps.flatMap(({ id, needs }) =>
    needs
      .filter((need) => known.has(need) && !needs.some((other) => other !== need && before(other).has(need)))
      .map((need) => ({ from: need, to: id })),
  );
  for (const { from, to } of links) graph.setEdge(from, to);
  // 并排的照文件里的先后从左到右
  const constraints = steps.flatMap((left, n) =>
    steps
      .slice(n + 1)
      .filter((right) => !before(left.id).has(right.id) && !before(right.id).has(left.id))
      .map((right) => ({ left: left.id, right: right.id })),
  );
  place(graph, { constraints });

  const at = (id: string): Box => {
    const { x = 0, y = 0 } = graph.node(id) as Partial<Box>;
    return { x: Math.round(x - NODE.width / 2), y: Math.round(y - NODE.height / 2) };
  };
  const boxes = new Map(steps.map(({ id }) => [id, at(id)]));
  const box = (id: string) => boxes.get(id) as Box;
  const rows = [...new Set([...boxes.values()].map(({ y }) => y))].sort((a, b) => a - b);

  // 中间隔着几层的线，每一层从哪里穿过去，dagre 留好了空
  const through = ({ from, to }: { from: string; to: string }) => {
    const { points = [] } = graph.edge(from, to) as { points?: Box[] };
    return rows
      .filter((y) => y > box(from).y && y < box(to).y)
      .map((y) => Math.round(points.find((p) => Math.abs(p.y - y - NODE.height / 2) < 1)?.x ?? box(to).x));
  };
  const middle = (id: string) => box(id).x + NODE.width / 2;
  const railOf = railPicker(links);
  const wires = links.map((link) => {
    const first = rows.indexOf(box(link.from).y);
    const lanes = [middle(link.from), ...through(link), middle(link.to)];
    const rails = lanes.map((x, n) => railOf(link, first + n, lanes[n - 1] ?? x, x));
    return { ...link, lanes, d: wirePath(lanes, rows.slice(first, first + lanes.length), rails) };
  });

  const used = [...wires.flatMap(({ lanes }) => lanes), ...[...boxes.values()].map(({ x }) => x)];
  const left = Math.min(...used);
  const right = Math.max(...used, ...[...boxes.values()].map(({ x }) => x + NODE.width));
  const backs = backLines(steps, boxes, { left, right });

  const edges = backs.flatMap(({ edge }) => edge);
  const from = Math.min(left, ...edges) - MARGIN;
  const width = Math.max(right, ...edges) + MARGIN - from;
  // 整张往右挪到从 0 开始：坐标都已经写进路径了，用一个平移比重写省事
  const move = ({ x, y }: Box): Box => ({ x: x - from, y });
  return {
    width,
    height: (rows.at(-1) ?? 0) + NODE.height,
    boxes: new Map([...boxes].map(([id, b]) => [id, move(b)])),
    wires: wires.map(({ lanes: _, d, ...wire }) => ({ ...wire, d: shift(d, -from) })),
    backs: backs.map(({ edge: _, at: point, d, ...back }) => ({
      ...back,
      d: shift(d, -from),
      ...(point ? { at: [point[0] - from, point[1]] as Point } : {}),
    })),
  };
}

/** 一步要等的全部步骤，隔着几步的也算 */
function memoBefore(steps: ReadonlyMap<string, Step>) {
  const found = new Map<string, Set<string>>();
  const before = (id: string): Set<string> => {
    const known = found.get(id);
    if (known) return known;
    const all = new Set<string>();
    found.set(id, all);
    for (const need of steps.get(id)?.needs ?? []) {
      all.add(need);
      for (const further of before(need)) all.add(further);
    }
    return all;
  };
  return before;
}

/**
 * 两层之间横着走的那一段排在哪一道。几条叠着走，看起来就是上面的每一步都连着下面的每一步：真是这样才叠，
 * 不是就错开。
 */
function railPicker(links: readonly { from: string; to: string }[]) {
  const linked = new Set(links.map(({ from, to }) => JSON.stringify([from, to])));
  const has = (from: string, to: string) => linked.has(JSON.stringify([from, to]));
  const taken: { from: string; to: string; row: number; left: number; right: number; rail: number }[] = [];
  return ({ from, to }: { from: string; to: string }, row: number, a: number, b: number): number => {
    const [left, right] = [Math.min(a, b), Math.max(a, b)];
    const beside = taken.filter((t) => t.row === row && t.left < right && left < t.right);
    const misread = beside.filter((t) => !(has(t.from, to) && has(from, t.to)));
    const rail = RAILS.find((y) => misread.every((t) => t.rail !== y)) ?? 0;
    if (left < right) taken.push({ from, to, row, left, right, rail });
    return rail;
  };
}

/** 竖着走，到两层之间拐：够高就一个 45° 斜过去，离得远就斜、平、斜 */
function wirePath(lanes: number[], rows: number[], rails: number[]): string {
  let d = `M${lanes[0]} ${(rows[0] ?? 0) + NODE.height}`;
  for (const [n, next] of lanes.entries()) {
    const from = lanes[n - 1];
    if (from === undefined || next === from) continue;
    const rail = rails[n] ?? 0;
    const bottom = (rows[n] ?? 0) - GAP.y / 2 + rail;
    const away = Math.abs(next - from);
    const way = Math.sign(next - from);
    const bend = Math.min(away / 2, GAP.y / 2 - 12 - Math.abs(rail));
    d += `V${bottom - bend}L${from + way * bend} ${bottom}H${next - way * bend}L${next} ${bottom + bend}`;
  }
  return `${d}V${rows[lanes.length - 1] ?? 0}`;
}

/** 退回：目标、次数和谁退的都一样、又在同一侧的，合成一条 */
function backLines(
  steps: readonly Step[],
  boxes: ReadonlyMap<string, Box>,
  { left, right }: { left: number; right: number },
) {
  const box = (id: string) => boxes.get(id) as Box;
  const clear = (id: string, side: Side) =>
    ![...boxes.values()].some(({ x, y }) => y === box(id).y && (x - box(id).x) * side > 0);
  const centre = (left + right) / 2;
  const groups = new Map<string, { from: string[]; to: string; side: Side; label: string }>();
  for (const { id, kind, redo } of steps) {
    if (!redo || !boxes.has(redo.step)) continue;
    // 走得通的那一侧；两侧都行就走近的
    const crowd = (side: Side) => Number(!clear(id, side)) + Number(!clear(redo.step, side));
    const near: Side = box(id).x + NODE.width / 2 > centre + 1 ? 1 : -1;
    const side = crowd(near) <= crowd(-near as Side) ? near : (-near as Side);
    const label = kind === "confirm" ? `你退回，最多 ${redo.times} 次` : `没过退回，最多 ${redo.times} 轮`;
    const key = JSON.stringify([redo.step, label, side]);
    const group = groups.get(key) ?? { from: [], to: redo.step, side, label };
    groups.set(key, group);
    group.from.push(id);
  }
  const edgeOf = (id: string, side: Side) => box(id).x + (side < 0 ? 0 : NODE.width);
  const wide = (label: string) => label.length * CHAR + 20;
  /** 每一侧最外面那一道到哪了。第一道就让开这一侧所有的字，后面的道只会更靠外 */
  const outer = { [-1]: LANE.first - left, 1: LANE.first + right };
  for (const { to, side, label } of groups.values())
    if (clear(to, side)) outer[side] = Math.max(outer[side], side * edgeOf(to, side) + wide(label));
  /** 自己也从这一侧退回的步骤：出去的走上面，进来的走下面，两条都往上去就不会交叉 */
  const leaves = new Set([...groups.values()].flatMap(({ from, side }) => from.map((id) => `${id}${side}`)));
  const enters = new Set([...groups.values()].map(({ to, side }) => `${to}${side}`));
  const entries = new Map<string, number>();
  return [...groups.values()].map(({ from, to, side, label }) => {
    const entry = entries.get(`${to}${side}`) ?? 0;
    entries.set(`${to}${side}`, entry + 1);
    const both = leaves.has(`${to}${side}`);
    const lane = side * outer[side];
    outer[side] += LANE.step;
    const into = box(to).y + NODE.height / 2 + entry * 14;
    /** 从一步的侧边到外面那一道；旁边有别的步骤挡着，就从两步中间绕到 `gap` 那么高再出去 */
    const out = (id: string, y: number, gap: number): Point[] => {
      if (clear(id, side))
        return [
          [edgeOf(id, side), y],
          [lane, y],
        ];
      const beside = edgeOf(id, side) + (side * GAP.x) / 2;
      return [
        [edgeOf(id, side), y],
        [beside, y],
        [beside, gap],
        [lane, gap],
      ];
    };
    const tail = out(to, into, box(to).y + NODE.height + 14).reverse();
    // 箭头前留一点空
    const end = tail.at(-1) as Point;
    end[0] += side * 7;
    const d = from
      .map((id) => {
        const up = enters.has(`${id}${side}`) ? 14 : 0;
        return chamfered([...out(id, box(id).y + NODE.height / 2 - up, box(id).y - 14), ...tail]);
      })
      .join("");
    // 字写在进目标的那一段上，挨着箭头；一上一下，第三条写不下
    const room = entry < (both ? 1 : 2) && clear(to, side);
    const beside = edgeOf(to, side) + (side < 0 ? 8 - wide(label) : 12);
    const at: Point | undefined = room ? [beside, entry === 0 && !both ? into - 23 : into + 4] : undefined;
    return { from, to, d, label, edge: [lane], ...(at ? { at } : {}) };
  });
}

/** 横平竖直的一串点，拐角削成 45° */
function chamfered(points: Point[]): string {
  const [first, ...rest] = points as [Point, ...Point[]];
  let d = `M${first[0]} ${first[1]}`;
  let from = first;
  for (const [n, corner] of rest.entries()) {
    const next = rest[n + 1];
    if (!next) {
      d += `L${corner[0]} ${corner[1]}`;
      break;
    }
    const cut = (to: Point): Point => {
      const far = Math.abs(to[0] - corner[0]) + Math.abs(to[1] - corner[1]);
      const by = Math.min(CORNER, far / 2) / (far || 1);
      return [corner[0] + (to[0] - corner[0]) * by, corner[1] + (to[1] - corner[1]) * by];
    };
    const [a, b] = [cut(from), cut(next)];
    d += `L${a[0]} ${a[1]}L${b[0]} ${b[1]}`;
    from = corner;
  }
  return d;
}

/** 路径里的横坐标都挪 `by`；这里只用 M、L、H、V */
function shift(d: string, by: number): string {
  return d
    .replace(/([ML])(-?[\d.]+)/g, (_, c: string, x: string) => `${c}${Number(x) + by}`)
    .replace(/H(-?[\d.]+)/g, (_, x: string) => `H${Number(x) + by}`);
}
