// @vitest-environment jsdom
import { expect, it } from "vitest";
import { buildPicture, layerName } from "./picture";

const layer = (key: string, fill: string, body = "<rect/>", more = "") =>
  `<g class="layer layer-${key}" fill="${fill}"${more}>${body}</g>`;
const svg = (body: string) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 9 9">${body}</svg>`;

it("图层：铜层在前，丝印随后，其余在最后，都从上往下；空的不列，先不显示的记着；底层蓝不当成原理图文字换色", () => {
  const made = buildPicture(
    svg(
      [
        layer("bottom-silk", "#66cc33"),
        layer("bottom-copper", "#0000ff"),
        layer("inner-1", "#999966"),
        layer("top-copper", "#f00"),
        layer("top-mask", "#800080", "<rect/>", ' display="none"'),
        layer("top-silk", "#ffcc00", ""),
        '<g c_partid="part"><text display="none">U1</text><rect width="1" height="1"/></g>',
      ].join(""),
    ),
  );
  expect(made?.layers.map(({ name, color, shown }) => [name, color, shown])).toEqual([
    ["顶层", "#ff0000", true],
    ["内层 1", "#999966", true],
    ["底层", "#0000ff", true],
    ["底层丝印", "#66cc33", true],
    ["顶层阻焊", "#800080", false],
  ]);
  expect([...(made?.refs ?? [])]).toEqual(["U1"]);
  expect(made?.svg.querySelector("[data-fill]")).toBeNull();
});

it("不认得的层照原名，太长的截断；颜色看不懂给灰的；不是 SVG 就没有图", () => {
  expect(layerName("heat")).toEqual({ name: "heat", main: false });
  expect(layerName("x".repeat(99)).name).toHaveLength(20);
  expect(layerName("top-paste")).toEqual({ name: "顶层钢网", main: false });
  expect(layerName("top-constructor")).toEqual({ name: "top-constructor", main: false });
  expect(buildPicture(svg(layer("heat", "url(#x)")))?.layers[0]?.color).toBe("#808080");
  expect(buildPicture("不是图")).toBeNull();
  expect(buildPicture(undefined)).toBeNull();
});
