// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { changedRefs, readParts } from "./model";
import { sanitizeSheet } from "./sanitize";

const pin = '<g c_partid="part_pin"><path d="M0 0h1"/><text c_partid="part_attr">VCC</text></g>';
const part = (ref: string, value?: string, pins = 2) =>
  `<g c_partid="part">${pin.repeat(pins)}<g/><text c_partid="part_attr"><tspan>${ref}</tspan></text>${value ? `<text><tspan>${value}</tspan></text>` : ""}</g>`;
const sheet = async (inner: string) => {
  const svg = await sanitizeSheet(`<svg viewBox="0 0 9 9">${inner}</svg>`);
  if (!svg) throw new Error("净化失败");
  return readParts(svg);
};

describe("图上的器件", () => {
  it("读出位号、值和引脚数；引脚名不当位号；多单元合并", async () => {
    const parts = await sheet(
      part("R1", "5.1kΩ") +
        part("C3") +
        part("U2", "LM358", 3) +
        part("U2", "LM358", 3) +
        '<g c_partid="netflag"><text>GND1</text></g>',
    );
    expect([...parts.keys()]).toEqual(["R1", "C3", "U2"]);
    expect(parts.get("R1")).toMatchObject({ value: "5.1kΩ", pins: 2 });
    expect(parts.get("C3")?.value).toBeUndefined();
    expect(parts.get("U2")).toMatchObject({ pins: 6 });
    expect(parts.get("U2")?.groups).toHaveLength(2);
  });

  it("改前改后变了哪些", async () => {
    const before = await sheet(part("R1", "10k") + part("R2", "1k") + part("C1", "1uF"));
    const after = await sheet(part("R1", "4.7k") + part("C1", "1uF") + part("C7"));
    expect(changedRefs(before, after)).toEqual({ before: ["R1", "R2"], after: ["R1", "C7"] });
  });
});
