import { describe, expect, it } from "vitest";
import { thumbGeometry } from "./scroll-thumb";

describe("thumbGeometry", () => {
  it("内容没超出时没有滑块", () => {
    expect(thumbGeometry(400, 400, 0)).toBeNull();
    expect(thumbGeometry(400, 400.5, 0)).toBeNull();
  });

  it("滑块从头走到尾；拖满轨道正好滚到底", () => {
    expect(thumbGeometry(400, 1600, 0)).toMatchObject({ start: 0, size: 100 });
    const end = thumbGeometry(400, 1600, 1200);
    expect(end).toMatchObject({ start: 300, size: 100 });
    expect((end?.ratio ?? 0) * 300).toBe(1200);
  });

  it("内容再长滑块也抓得住，回弹时不出轨道", () => {
    expect(thumbGeometry(400, 100_000, 0)?.size).toBe(28);
    expect(thumbGeometry(400, 1600, -50)?.start).toBe(0);
    expect(thumbGeometry(400, 1600, 9999)?.start).toBe(300);
  });
});
