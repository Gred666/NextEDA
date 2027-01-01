// 渲染层的 tsconfig 不带 Node 类型；这个测试要读样式源文件，单独引入（vitest 里 ?raw 拿不到 CSS 模块的原文）
/// <reference types="node" />
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";

// 沉金只给图形用：焦点环（outline）和当前页的指示条（.tab::after 的底）。
// 不铺面、不做按钮底、不做字色（design/设计.md 第 1、3 节），新加的用法要先改文档再改这里。
const ROOT = join(__dirname, "..");

function cssFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? cssFiles(join(dir, e.name)) : e.name.endsWith(".css") ? [join(dir, e.name)] : [],
  );
}

/** 每条用了 --color-accent 的声明：文件、选择器、属性 */
function accentUses(): string[] {
  return cssFiles(ROOT).flatMap((file) => {
    const css = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    return [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap(([, selector, body]) =>
      (body ?? "")
        .split(";")
        .filter((decl) => decl.includes("var(--color-accent)"))
        .map(
          (decl) =>
            `${relative(ROOT, file).replaceAll("\\", "/")} ${selector?.trim()} ${decl.split(":")[0]?.trim()}`,
        ),
    );
  });
}

describe("沉金只给图形用", () => {
  it("只出现在焦点环、指示条和几处图形记号上", () => {
    expect(accentUses().sort()).toEqual(
      [
        ":focus-visible outline",
        // 输入框的焦点环画在外框上（design/设计.md 7.2.6），仍是焦点环
        "chat/Chat.module.css .composer:has(.field:focus-visible)::after background",
        // 进行中沿走线跑的那个信号（同上）
        "chat/Chat.module.css .run stroke",
        // 流程图上正在做的那一步，同一个信号沿线跑过去（design/设计.md 第 15 节）
        "flow/Flow.module.css .signal stroke",
        // 首页那束走线里的两根（design/设计.md 第 12 节）
        "home/Home.module.css .lit stroke",
        // 对话里的位号：悬停或正看着时下划线换色；图上器件悬停时淡淡一层（design/设计.md 12.8）
        'chat/Markdown.module.css .ref:hover,\n.ref[aria-pressed="true"] text-decoration-color',
        "sheet/Sheet.module.css .spot:hover fill",
        // 图那一块四页的当前页指示条（design/设计.md 第 12 节）
        "stage/Stage.module.css .indicator::after background",
        // 物料行整行能点，焦点环画在铺满这一行的热区上
        "stage/Stage.module.css .bom tbody button:focus-visible::after outline",
      ]
        .map((s) => (s.startsWith(":") ? `tokens.css ${s}` : s))
        .sort(),
    );
  });
});
