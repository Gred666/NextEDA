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
});
