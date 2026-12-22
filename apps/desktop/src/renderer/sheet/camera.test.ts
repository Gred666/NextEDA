import { describe, expect, it } from "vitest";
import {
  fling,
  frameBox,
  HOME,
  MAX_SCALE,
  MIN_SCALE,
  type Motion,
  mergeOverlapping,
  springStep,
  toView,
  union,
  zoomAt,
} from "./camera";

const at = (cam: { x: number; y: number; s: number }, px: number) => (px - cam.x) / cam.s;

describe("画布镜头", () => {
  it("缩放时指针底下的那一点不动，倍数有上下限", () => {
    const from = { x: 30, y: -10, s: 2 };
    const to = zoomAt(from, 1.5, 200, 100);
    expect(to.s).toBe(3);
    expect(at(to, 200)).toBeCloseTo(at(from, 200));
    expect(zoomAt(from, 1e6, 0, 0).s).toBe(MAX_SCALE);
    expect(zoomAt(from, 1e-6, 0, 0).s).toBe(MIN_SCALE);
  });

  it("SVG 坐标换成画布坐标（居中等比）", () => {
    const view = toView(
      { x: 10, y: -100, width: 5, height: 5 },
      { x: 10, y: -100, width: 100, height: 100 },
      { width: 400, height: 200 },
    );
    expect(view).toEqual({ x: 100, y: 0, width: 10, height: 10 });
  });

  it("对准一个框：框在画布中间，占指定比例", () => {
    const cam = frameBox({ x: 100, y: 100, width: 100, height: 50 }, { width: 800, height: 600 }, 0.5);
    expect(cam.s).toBe(4);
    expect(cam.x + cam.s * 150).toBe(400);
    expect(cam.y + cam.s * 125).toBe(300);
    expect(frameBox({ x: 0, y: 0, width: 1, height: 1 }, { width: 800, height: 600 }, 0.5, 2.4).s).toBe(2.4);
    expect(frameBox({ x: 0, y: 0, width: 0, height: 0 }, { width: 8, height: 6 }, 1)).toEqual(HOME);
  });

  it("合并框", () => {
    expect(union([])).toBeNull();
    expect(
      union([
        { x: 0, y: 0, width: 2, height: 2 },
        { x: 5, y: -1, width: 1, height: 1 },
      ]),
    ).toEqual({ x: 0, y: -1, width: 6, height: 3 });
  });

  it("弹簧从当前位置和速度接着走，一秒内到位，不大幅回弹；掉帧也不发散", () => {
    const goal = { x: 100, y: 0, s: 2 };
    let motion: Motion & { done?: boolean } = { cam: { x: 0, y: 0, s: 1 }, velocity: { x: 0, y: 0, s: 0 } };
    let peak = 0;
    let frames = 0;
    while (!motion.done && frames < 200) {
      motion = springStep(motion, goal, 1 / 60);
      peak = Math.max(peak, motion.cam.x);
      frames++;
    }
    expect(motion.cam).toEqual(goal);
    expect(frames).toBeLessThan(60);
    expect(peak).toBeLessThan(101);
    const half = springStep(
      { cam: { x: 50, y: 0, s: 1 }, velocity: { x: 800, y: 0, s: 0 } },
      { x: 0, y: 0, s: 1 },
      1 / 60,
    );
    expect(half.cam.x).toBeGreaterThan(50);
    expect(
      Math.abs(springStep({ cam: { x: 0, y: 0, s: 1 }, velocity: { x: 0, y: 0, s: 0 } }, goal, 0.5).cam.x),
    ).toBeLessThan(150);
  });

  it("松手后顺着速度滑", () => {
    expect(fling({ x: 10, y: 10, s: 1 }, 1000, -500)).toEqual({ x: 170, y: -70, s: 1 });
  });
});

describe("重叠的框", () => {
  it("并成互不相交的几个，连锁重叠也并到底", () => {
    const merged = mergeOverlapping([
      { x: 0, y: 0, width: 2, height: 2 },
      { x: 5, y: 0, width: 2, height: 2 },
      { x: 1, y: 1, width: 5, height: 2 },
      { x: 20, y: 0, width: 1, height: 1 },
    ]);
    expect(merged).toEqual([
      { x: 0, y: 0, width: 7, height: 3 },
      { x: 20, y: 0, width: 1, height: 1 },
    ]);
  });
});
