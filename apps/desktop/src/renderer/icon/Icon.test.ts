// 渲染层的 tsconfig 不带 Node 类型；这个测试要扫源文件，单独引入
/// <reference types="node" />
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import * as glyphs from "./glyphs";
import { Icon, symbol } from "./Icon";

const ROOT = join(__dirname, "..");

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? sources(join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [join(dir, e.name)] : [],
  );
}

describe("Material Symbols", () => {
  it("全产品只用 Outlined 一套，每个图标单独引入（不整包引入）", () => {
    const imports = sources(ROOT).flatMap((file) =>
      [...readFileSync(file, "utf8").matchAll(/["'](@material-symbols\/[^"']*)["']/g)].map(
        ([, spec]) => spec,
      ),
    );
    expect(imports.length).toBeGreaterThan(0);
    for (const spec of imports)
      expect(spec).toMatch(/^@material-symbols\/svg-400\/outlined\/[a-z0-9_]+\.svg\?raw$/);
  });

  it("引进来的每个图标都取到了路径", () => {
    for (const glyph of Object.values(glyphs)) expect(glyph.fill ?? glyph.stroke).toBeTruthy();
  });

  it("SVG 的格式不是预期的就报错，不静默画空", () => {
    const one = '<svg viewBox="0 -960 960 960"><path d="M0 0h1"/></svg>';
    expect(symbol(one)).toEqual({ viewBox: "0 -960 960 960", fill: "M0 0h1" });
    expect(() => symbol('<svg viewBox="0 0 24 24"><path d="M0 0h1"/></svg>')).toThrow();
    expect(() => symbol('<svg viewBox="0 -960 960 960"><path d="M0 0"/><path d="M1 1"/></svg>')).toThrow();
  });
});

describe("Icon", () => {
  const render = (props: Parameters<typeof Icon>[0]) => renderToStaticMarkup(createElement(Icon, props));

  it("给了名字时读屏读名字", () => {
    const html = render({ glyph: glyphs.net, label: "网络" });
    expect(html).toContain('role="img"');
    expect(html).toContain('aria-label="网络"');
    expect(html).not.toContain("aria-hidden");
  });

  it("旁边有文字时对读屏隐藏，也不进 Tab 顺序", () => {
    const html = render({ glyph: glyphs.arrowBack, decorative: true });
    expect(html).toContain('aria-hidden="true"');
    expect(html).toContain('focusable="false"');
    expect(html).not.toContain("role=");
  });

  it("颜色只跟 currentColor，图标里没有写死的颜色", () => {
    for (const glyph of Object.values(glyphs)) {
      const html = render({ glyph, decorative: true });
      expect(html).toMatch(/currentColor/);
      expect(html).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(/i);
    }
  });
});
