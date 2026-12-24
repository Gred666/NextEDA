import { describe, expect, it } from "vitest";
import { PROMPTS, pickPrompt } from "./prompts";

/** 按情况能问到的全部标题 */
const reachable = (hasProject: boolean, hour: number) =>
  new Set(PROMPTS.map((_, i) => pickPrompt({ hasProject, hour }, () => i / PROMPTS.length).title));

describe("pickPrompt", () => {
  it("没有项目时不问接着做的话；早晚各有各的", () => {
    expect(PROMPTS.length).toBeGreaterThanOrEqual(12);
    for (const title of reachable(false, 10))
      expect(PROMPTS.find((p) => p.title === title)?.returning).toBeUndefined();
    expect(reachable(true, 10)).toContain("今天从哪块板开始？");
    expect(reachable(true, 10)).not.toContain("今晚要调通什么？");
    expect(reachable(true, 22)).toContain("今晚要调通什么？");
    expect(reachable(true, 2)).not.toContain("今天从哪块板开始？");
    expect(pickPrompt({ hasProject: true, hour: 10 }, () => 0.999999).title).toMatch(/？$/);
  });

  it("新用户不问已经做过的板子；有项目的先跟上次停在哪对得上", () => {
    const fresh = reachable(false, 10);
    for (const title of ["这版敢直接下单吗？", "板子回来了，哪里不对？", "现在卡在哪一步？"])
      expect(fresh).not.toContain(title);
    const stuck = () => 0;
    expect(pickPrompt({ hasProject: true, hour: 10, last: "failed" }, stuck).title).toBe("现在卡在哪一步？");
    expect(pickPrompt({ hasProject: true, hour: 10, last: "new" }, stuck).title).toBe("想做一块什么板子？");
  });

  it("例子一行放得下", () => {
    for (const p of PROMPTS) expect([...p.example].length).toBeLessThanOrEqual(28);
  });
});
