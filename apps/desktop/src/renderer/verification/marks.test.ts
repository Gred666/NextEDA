// 渲染层的 tsconfig 不带 Node 类型；这个测试要读样式源文件，单独引入（vitest 里 ?raw 拿不到 CSS 模块的原文）
/// <reference types="node" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { BASELINE, COVERAGE, STATE } from "./marks";

const css = readFileSync(join(__dirname, "../Mark.module.css"), "utf8");

/** 用了某个颜色变量的规则的选择器 */
const selectorsUsing = (variable: string): string[] =>
  [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)]
    .filter(([, , body]) => body?.includes(`var(${variable})`))
    .map(([, selector]) => selector?.replace(/\/\*[\s\S]*?\*\//g, "").trim() ?? "");

describe("标记", () => {
  it("覆盖四档都不用 ●（pass）", () => {
    expect(Object.values(COVERAGE).map((c) => c.mark)).not.toContain("pass");
  });

  it("绿色（--color-pass）只在 ● 上用，覆盖条和 ⊘ 都不用", () => {
    expect(selectorsUsing("--color-pass")).toEqual([".pass"]);
  });

  it("琥珀色（--color-insufficient）只在数据不足的 ◌ 上用", () => {
    expect(STATE.insufficient.mark).toBe("insufficient");
    expect(selectorsUsing("--color-insufficient")).toEqual([".insufficient"]);
  });

  it("发现四态和覆盖四档的形状互不重复，「不适用」不配形状", () => {
    const marks = [...Object.values(STATE), ...Object.values(COVERAGE)]
      .map((m) => m.mark)
      .filter((m) => m !== null);
    expect(new Set(marks).size).toBe(marks.length);
    expect(STATE.inapplicable.mark).toBeNull();
  });
});

describe("基线标记", () => {
  it("协议的五个值各有说法，不借通过、失败的字", () => {
    const texts = Object.values(BASELINE).map((text) => text("fail"));
    expect(texts).toEqual(["新增", "未变", "变差", "已消失", "变好了，仍没通过"]);
  });

  it("只有「变好」按这次通不通过分两种说法：通过是已修复，没通过不能说成修好", () => {
    const { improved, ...rest } = BASELINE;
    for (const text of Object.values(rest)) expect(text("pass")).toBe(text("insufficient"));
    expect(improved("pass")).toBe("已修复");
    for (const state of ["fail", "insufficient", "inapplicable"] as const) {
      expect(improved(state)).toBe("变好了，仍没通过");
    }
  });
});
