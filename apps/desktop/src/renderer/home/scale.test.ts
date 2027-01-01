import { expect, it } from "vitest";
import { drawnAt, ROOM, rulerOf, sharedScale, sizeOf } from "./scale";

const board = (width: number, height: number) => ({ width, height });

it("多大只听图自己写的毫米；没写、写别的单位、写在里面的都不算", () => {
  const svg = (root: string) =>
    `<?xml version="1.0"?>\n<svg xmlns="x" ${root}><rect width="9mm" height="9mm"/></svg>`;
  expect(sizeOf(svg('viewBox="0 0 50.8 34" width="50.8mm" height="34.036mm"'))).toEqual(board(50.8, 34.036));
  expect(sizeOf(svg('height="34mm" width="50mm"'))).toEqual(board(50, 34));
  for (const other of [
    'viewBox="0 0 50 34"',
    'width="50mm"',
    'width="50" height="34"',
    'width="0mm" height="1mm"',
  ])
    expect(sizeOf(svg(other))).toBeNull();
});

it("同一比例：最大的那块正好放得下，别的照样小", () => {
  const sizes = [board(50, 34), board(100, 40), board(25, 25)];
  const scale = sharedScale(sizes) as number;
  expect(scale).toBeCloseTo(ROOM.width / 100);
  const drawn = sizes.map((s) => drawnAt(s, scale) as { width: number; height: number });
  for (const d of drawn) {
    expect(d.width).toBeLessThanOrEqual(ROOM.width + 1e-6);
    expect(d.height).toBeLessThanOrEqual(ROOM.height + 1e-6);
  }
  expect((drawn[0]?.width ?? 0) / (drawn[1]?.width ?? 0)).toBeCloseTo(0.5);
});

it("差太多、或者有一块不知道多大，就各按各的，不摆比例尺", () => {
  expect(sharedScale([board(300, 200), board(20, 20)])).toBeNull();
  expect(sharedScale([board(50, 34), null])).toBeNull();
  expect(sharedScale([])).toBeNull();
  expect(drawnAt(board(20, 20), null)).toEqual({ width: 214, height: 214 });
  expect(drawnAt(null, null)).toBeNull();
});

it("比例尺是个整数，不短于 40 像素", () => {
  for (const scale of [0.1, 0.5, 1, 3.2, 6.3, 20]) {
    const mm = rulerOf(scale);
    expect(mm * scale).toBeGreaterThanOrEqual(40);
    expect(Number.isInteger(mm)).toBe(true);
  }
  expect(rulerOf(6.3)).toBe(10);
});
