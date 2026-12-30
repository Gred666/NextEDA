import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";

// 浏览器遇到没定义的 `var(--名字)` 不报错，悄悄用继承来的值
it("样式里用到的令牌都有定义", () => {
  const defined = new Set<string>();
  const used: { name: string; file: string }[] = [];
  for (const file of readdirSync(__dirname, { recursive: true, encoding: "utf8" })) {
    if (!/\.(css|tsx?|html)$/.test(file) || /\.test\.tsx?$/.test(file)) continue;
    const text = readFileSync(join(__dirname, file), "utf8");
    // `--x: …` 写在样式里，`"--x": …` 写在组件的 style 里
    for (const [, name] of text.matchAll(/(--[\w-]+)["']?\s*:/g)) defined.add(name as string);
    for (const [, name] of text.matchAll(/var\(\s*(--[\w-]+)/g)) used.push({ name: name as string, file });
  }
  expect(used.length).toBeGreaterThan(100);
  expect(used.filter(({ name }) => !defined.has(name))).toEqual([]);
});
