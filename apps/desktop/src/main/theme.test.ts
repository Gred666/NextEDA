import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PALETTE, TITLEBAR_HEIGHT } from "./theme";

const TOKENS = readFileSync(join(__dirname, "../renderer/tokens.css"), "utf8");

/** tokens.css 里某个角色的亮、暗两个值 */
function role(name: string): { light: string; dark: string } {
  const m = new RegExp(`--${name}: light-dark\\((#[0-9a-f]{6}), (#[0-9a-f]{6})\\);`).exec(TOKENS);
  if (!m?.[1] || !m[2]) throw new Error(`tokens.css 里没有 --${name}`);
  return { light: m[1], dark: m[2] };
}

describe("主进程的窗口颜色和 tokens.css 一致", () => {
  it.each([
    ["surface", "color-surface"],
    ["surfaceContainer", "color-surface-container"],
    ["onSurfaceVariant", "color-on-surface-variant"],
  ] as const)("%s 对应 --%s", (key, token) => {
    const { light, dark } = role(token);
    expect(PALETTE.light[key]).toBe(light);
    expect(PALETTE.dark[key]).toBe(dark);
  });

  it("顶栏高度对应 --titlebar-height", () => {
    expect(TOKENS).toContain(`--titlebar-height: ${TITLEBAR_HEIGHT}px;`);
  });
});
