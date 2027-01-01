import { expect, it } from "vitest";
import { type FlowLayout, layoutFlow, NODE } from "./layout";

type Step = Parameters<typeof layoutFlow>[0][number];
const step = (id: string, needs: string[] = [], redo?: Step["redo"], kind: Step["kind"] = "role"): Step => ({
  id,
  kind,
  needs,
  ...(redo ? { redo } : {}),
});

/** 仓库自带的三个例子的形状，加上几种容易画坏的 */
const FLOWS: Record<string, Step[]> = {
  一步: [step("a")],
  一列: [step("a"), step("b", ["a"], { step: "a", times: 1 }), step("c", ["b"])],
  双模型复核: [
    step("prepare"),
    step("a", ["prepare"], { step: "prepare", times: 3 }),
    step("b", ["prepare"], { step: "prepare", times: 3 }),
    step("sign", ["a", "b"], { step: "prepare", times: 2 }, "confirm"),
  ],
  选型: [
    step("select"),
    step("lib", ["select"]),
    step("supply", ["select"]),
    step("gates", ["select", "lib", "supply"], { step: "select", times: 2 }),
    step("confirm", ["gates"], undefined, "confirm"),
  ],
  退回到中间的一步: [
    step("s"),
    step("a", ["s"]),
    step("b", ["s"]),
    step("c", ["s"]),
    step("check", ["b"], { step: "b", times: 2 }),
    step("other", ["a"]),
    step("last", ["c"]),
  ],
  一步又退回又被退回: [
    step("export"),
    step("a", ["export"]),
    step("b", ["export"]),
    step("merge", ["a", "b"], { step: "export", times: 2 }),
    step("ok", ["merge"], { step: "merge", times: 2 }, "confirm"),
  ],
  隔着一层: [step("a"), step("b", ["a"]), step("x", ["a"]), step("y", ["x"]), step("d", ["b", "y"])],
  两头开始: [step("a"), step("b"), step("c", ["a"]), step("d", ["a", "b"]), step("e", ["c", "d"])],
  互不相干: [step("a"), step("b"), step("c")],
  交叉着等: [
    step("s"),
    step("a", ["s"], undefined, "confirm"),
    step("b", ["s"]),
    step("both", ["a", "b"]),
    step("one", ["a"]),
  ],
};

/** 路径上每隔一小段取一个点 */
function along(d: string): [number, number][] {
  const points: [number, number][] = [];
  let at: [number, number] = [0, 0];
  for (const [, command, numbers = ""] of d.matchAll(/([MLHV])([-\d. ]+)/g)) {
    const n = numbers.trim().split(" ").map(Number) as [number, number];
    const to: [number, number] = command === "H" ? [n[0], at[1]] : command === "V" ? [at[0], n[0]] : n;
    if (command !== "M") {
      const far = Math.max(1, Math.ceil(Math.hypot(to[0] - at[0], to[1] - at[1]) / 2));
      for (let i = 0; i <= far; i++)
        points.push([at[0] + ((to[0] - at[0]) * i) / far, at[1] + ((to[1] - at[1]) * i) / far]);
    }
    at = to;
  }
  return points;
}
const inside = ([x, y]: [number, number], { x: left, y: top }: { x: number; y: number }) =>
  x > left + 1 && x < left + NODE.width - 1 && y > top + 1 && y < top + NODE.height - 1;

const crossed = ({ boxes }: FlowLayout, d: string) =>
  [...boxes].filter(([, box]) => along(d).some((point) => inside(point, box))).map(([id]) => id);

it.each(Object.entries(FLOWS))("%s：步骤不叠，线不从步骤里穿过，都在画布里", (_name, steps) => {
  const drawn = layoutFlow(steps);
  const boxes = [...drawn.boxes.values()];
  for (const [n, a] of boxes.entries())
    for (const b of boxes.slice(n + 1))
      expect(Math.abs(a.x - b.x) >= NODE.width || Math.abs(a.y - b.y) >= NODE.height).toBe(true);
  for (const { d } of [...drawn.wires, ...drawn.backs]) {
    expect(crossed(drawn, d)).toEqual([]);
    for (const [x, y] of along(d)) {
      expect(x).toBeGreaterThanOrEqual(0);
      expect(x).toBeLessThanOrEqual(drawn.width);
      expect(y).toBeGreaterThanOrEqual(0);
      expect(y).toBeLessThanOrEqual(drawn.height);
    }
  }
  // 先做的在上面
  for (const { from, to } of drawn.wires)
    expect(drawn.boxes.get(from)?.y).toBeLessThan(drawn.boxes.get(to)?.y ?? 0);
});

it("并排的照文件里的先后从左到右；已经看得出的先后不重复画", () => {
  const review = layoutFlow(FLOWS.双模型复核 as Step[]);
  expect(review.boxes.get("a")?.x).toBeLessThan(review.boxes.get("b")?.x ?? 0);
  const parts = layoutFlow(FLOWS.选型 as Step[]);
  expect(parts.wires.filter(({ to }) => to === "gates").map(({ from }) => from)).toEqual(["lib", "supply"]);
});

it("退回的线：写明谁退、几次；同一侧退到同一步的合成一条，字不压着步骤", () => {
  const { backs, boxes } = layoutFlow(FLOWS.双模型复核 as Step[]);
  expect(backs.map(({ from, to, label }) => [from, to, label])).toEqual([
    [["a"], "prepare", "没过退回，最多 3 轮"],
    [["b"], "prepare", "没过退回，最多 3 轮"],
    [["sign"], "prepare", "你退回，最多 2 次"],
  ]);
  for (const { at, label } of backs) {
    const [x, y] = at as [number, number];
    for (const box of boxes.values())
      for (const dx of [0, label.length * 13]) expect(inside([x + dx, y + 9], box)).toBe(false);
  }
  const same = layoutFlow([
    step("a"),
    step("b", ["a"], { step: "a", times: 1 }),
    step("c", ["b"], { step: "a", times: 1 }),
  ]);
  expect(same.backs.map(({ from }) => from)).toEqual([["b", "c"]]);
});

it.each(Object.entries(FLOWS))("%s：退回的线不和别的线叠着走，也不从字上过", (_name, steps) => {
  const { backs, width } = layoutFlow(steps);
  for (const [n, a] of backs.entries()) {
    const path = along(a.d);
    for (const b of backs.slice(n + 1)) {
      // 垂直交叉只碰几个点；叠着走才会连着一长串
      const shared = along(b.d).filter(([x, y]) => path.some(([u, v]) => Math.hypot(u - x, v - y) < 3));
      expect(shared.length).toBeLessThan(8);
    }
    for (const { at, label } of backs) {
      if (!at) continue;
      expect(at[0]).toBeGreaterThanOrEqual(0);
      expect(at[0] + label.length * 13).toBeLessThanOrEqual(width);
      const over = path.filter(
        ([x, y]) => x > at[0] && x < at[0] + label.length * 13 - 8 && y > at[1] + 2 && y < at[1] + 16,
      );
      expect(over).toEqual([]);
    }
  }
});

it.each(Object.entries(FLOWS))("%s：线只在真的都连着时才叠着走，不会看成多等了一步", (_name, steps) => {
  const { wires } = layoutFlow(steps);
  const linked = (from: string, to: string) => wires.some((w) => w.from === from && w.to === to);
  for (const [n, a] of wires.entries()) {
    const path = along(a.d);
    for (const b of wires.slice(n + 1)) {
      if (linked(a.from, b.to) && linked(b.from, a.to)) continue;
      const shared = along(b.d).filter(([x, y]) => path.some(([u, v]) => Math.hypot(u - x, v - y) < 2));
      expect(shared.length, `${a.from} ${a.to} / ${b.from} ${b.to}`).toBeLessThan(8);
    }
  }
});

it("指着没有的步骤也画得出来：写错的流程同样要给人看", () => {
  const { wires, backs, boxes } = layoutFlow([step("a", ["gone"], { step: "gone", times: 1 })]);
  expect([wires, backs, boxes.size]).toEqual([[], [], 1]);
});
