// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { parseColor, sanitizeSheet } from "./sanitize";

const wrap = (inner: string, attrs = "") =>
  `<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="100" viewBox="0 0 100 100" ${attrs}>${inner}</svg>`;

const MALICIOUS = wrap(
  `<script>window.pwned=1</script>
   <style>@import url(http://evil.example/a.css); * { fill: url(http://evil.example/x) }</style>
   <foreignObject><iframe src="http://evil.example"></iframe><img src="x" onerror="window.pwned=1"/></foreignObject>
   <a xlink:href="javascript:window.pwned=1"><rect onclick="window.pwned=1" width="10" height="10"/></a>
   <image href="http://evil.example/t.png" width="1" height="1"/>
   <image xlink:href="//evil.example/t.png" width="1" height="1"/>
   <image href="data:text/html;base64,PHNjcmlwdD4=" width="1" height="1"/>
   <use href="http://evil.example/s.svg#a"/>
   <animate attributeName="href" values="javascript:alert(1)"/>
   <set attributeName="onload" to="alert(1)"/>
   <rect width="1" height="1" fill="url(http://evil.example/f)" filter="url(http://evil.example/f)"/>
   <rect width="1" height="1" style="fill:u\\72l(http://evil.example/g);mask:url('http://evil.example/m');behavior:url(x)"/>
   <rect width="1" height="1" stroke="image-set('http://evil.example/i' 1x)" data-pending-decision="" aria-label="同意"/>
   <g id="ok" onload="window.pwned=1"><title>保留</title></g>`,
  'onload="window.pwned=1"',
);

describe("图纸净化", () => {
  it("恶意内容一样不留", async () => {
    const svg = await sanitizeSheet(MALICIOUS);
    const out = svg?.outerHTML ?? "";
    expect(out).toContain("保留");
    for (const bad of [
      "script",
      "<style",
      "foreignObject",
      "iframe",
      "<a ",
      "animate",
      "<set",
      "<use",
      "evil.example",
      "javascript",
      "onload",
      "onclick",
      "onerror",
      "text/html",
      "behavior",
      "data-pending-decision",
      "aria-label",
      "style=",
      "nx-on",
    ]) {
      expect(out, bad).not.toContain(bad);
    }
  });

  it("style 拆成呈现属性，嘉立创的原色打上记号，别的颜色原样", async () => {
    const svg = await sanitizeSheet(
      wrap(
        `<path d="M0 0h1" style="stroke:#A00000;stroke-width:1;fill:none"/>
         <circle r="1" style="stroke:#999999;fill:#999999B3"/>
         <path d="M0 0h2" style="stroke:#123456"/>`,
        'style="fill:#FFFCF8;"',
      ),
    );
    expect(svg?.getAttribute("data-fill")).toBe("paper");
    const [a, dot, other] = svg?.querySelectorAll("path, circle") ?? [];
    expect(a?.getAttribute("stroke")).toBe("#A00000");
    expect(a?.getAttribute("data-stroke")).toBe("part");
    expect(dot?.getAttribute("data-fill")).toBe("dot");
    expect(dot?.getAttribute("fill-opacity")).toBe("0.70");
    expect(other?.getAttribute("stroke")).toBe("#123456");
    expect(other?.hasAttribute("data-stroke")).toBe(false);
  });

  it("本图内部的引用改成带前缀的 id；蒙版里的颜色不动；内嵌图留着", async () => {
    const svg = await sanitizeSheet(
      wrap(
        `<defs><mask id="m"><rect width="1" height="1" fill="#000000"/></mask></defs>
         <rect width="1" height="1" mask="url(#m)"/>
         <image width="1" height="1" xlink:href="data:image/png;base64,iVBORw0KGgo="/>`,
      ),
    );
    const id = svg?.querySelector("mask")?.id ?? "";
    expect(id).toMatch(/^s\d+-m$/);
    expect(svg?.querySelector("rect[mask]")?.getAttribute("mask")).toBe(`url(#${id})`);
    expect(svg?.querySelector("mask rect")?.hasAttribute("data-fill")).toBe(false);
    expect(svg?.querySelector("image")?.getAttribute("xlink:href")).toMatch(/^data:image\/png/);
  });

  it("不是 SVG 返回 null", async () => {
    expect(await sanitizeSheet("<html><body>hi</body></html>")).toBeNull();
    expect(await sanitizeSheet("")).toBeNull();
    expect(await sanitizeSheet('<svg xmlns="http://www.w3.org/2000/svg"></svg>')).toBeNull();
  });

  it("颜色的几种写法", () => {
    expect(parseColor("#A00")).toEqual({ hex: "#aa0000", alpha: 1 });
    expect(parseColor("rgb(0, 136, 0)")).toEqual({ hex: "#008800", alpha: 1 });
    expect(parseColor("var(--x)")).toBeNull();
  });
});

it("大图分批净化：中间让出过，每一批里的恶意内容照样去掉，顺序不变", async () => {
  const groups = Array.from(
    { length: 1500 },
    (_, i) =>
      `<g id="g${i}" onload="x()"><script>x()</script><rect width="1" height="1"/><path d="M0 0h1"/></g>`,
  ).join("");
  let paused = 0;
  let now = 0;
  const clock = vi.spyOn(performance, "now").mockImplementation(() => (now += 100));
  const svg = await sanitizeSheet(wrap(groups), async () => {
    paused++;
  });
  clock.mockRestore();
  expect(paused).toBeGreaterThan(2);
  expect(svg?.querySelectorAll("script, [onload]")).toHaveLength(0);
  const ids = [...(svg?.querySelectorAll("g") ?? [])].map((g) => g.id.replace(/^s\d+-/, ""));
  expect(ids).toEqual(Array.from({ length: 1500 }, (_, i) => `g${i}`));
});
