// 渲染层的 tsconfig 不带 Node 类型；这个测试要读样式源文件，单独引入
/// <reference types="node" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const css = readFileSync(join(__dirname, "CapabilityMark.module.css"), "utf8");

/** 选择器 → 规则体 */
const rules = new Map(
  [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)].map(([, selector, body]) => [
    selector?.replace(/\/\*[\s\S]*?\*\//g, "").trim() ?? "",
    body ?? "",
  ]),
);

describe("能力状态的形状（#101）", () => {
  it("不用绿色，也不用圆：不和核验四态的 ● 混", () => {
    expect(css).not.toContain("--color-pass");
    expect(css).not.toContain("border-radius");
  });

  it("只有「本机已核」是实线实心，声明和在场画虚线", () => {
    expect(rules.get(".verified")).toMatch(/border:[^;]*\bsolid\b/);
    expect(rules.get(".verified")).toContain("background: var(--color-primary)");
    expect(rules.get(".present")).toContain("dashed");
    expect(rules.get(".declared")).toContain("dotted");
    for (const sel of [".present", ".declared", ".failed", ".undeclared"])
      expect(rules.get(sel)).not.toMatch(/background:\s*var\(--color-primary\)/);
  });

  it("探过没过和还没探过的虚线样式不同", () => {
    const style = (sel: string) => /\b(dashed|dotted|solid)\b/.exec(rules.get(sel) ?? "")?.[1];
    expect(style(".failed")).toBe("dashed");
    expect(rules.get(".failed")).toContain("linear-gradient");
    expect(rules.get(".present")).not.toContain("linear-gradient");
  });
});
