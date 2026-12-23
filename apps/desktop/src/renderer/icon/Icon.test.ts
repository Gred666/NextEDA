import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import * as glyphs from "./glyphs";
import { Icon } from "./Icon";

describe("Icon", () => {
  const render = (props: Parameters<typeof Icon>[0]) => renderToStaticMarkup(createElement(Icon, props));

  it("给了名字时读屏读名字", () => {
    const html = render({ glyph: glyphs.settings, label: "设置" });
    expect(html).toContain('role="img"');
    expect(html).toContain('aria-label="设置"');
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
      expect(html).toMatch(/<(path|circle|rect)/);
      expect(html).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(/i);
    }
  });
});
