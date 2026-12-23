// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { connected, type Point, type Wiring } from "./leads";

const el = (name: string) => Object.assign(document.createElement("i"), { id: name });
const wire = (name: string, ...points: Point[]) => ({ el: el(name), points });
const mark = (name: string, at: Point) => ({ el: el(name), at });

const wiring: Wiring = {
  pins: new Map([
    [
      "R7",
      [
        [10, 0],
        [20, 0],
      ],
    ],
    [
      "R8",
      [
        [10, 50],
        [20, 50],
      ],
    ],
  ]),
  wires: [
    wire("sda", [20, 0], [60, 0]),
    wire("sda-turn", [60, 0], [60, 30]),
    wire("scl", [20, 50], [60, 50]),
    wire("far", [200, 0], [240, 0]),
  ],
  marks: [
    mark("label-sda", [40, -1]),
    mark("label-turn", [60, 15]),
    mark("dot-sda", [60, 30]),
    mark("label-scl", [40, 50]),
    mark("label-far", [220, 0]),
    mark("label-near-but-off", [40, 6]),
  ],
  flags: [
    { el: el("gnd"), pins: [[10, 0]] },
    { el: el("gnd-other"), pins: [[240, 0]] },
  ],
};

describe("器件连着的东西", () => {
  it("引脚上的导线顺着走，线上的网络名、圆点和接着的电源符号一起亮，别人的不亮", () => {
    expect(connected(wiring, ["R7"]).map((e) => e.id)).toEqual([
      "sda",
      "sda-turn",
      "gnd",
      "label-sda",
      "label-turn",
      "dot-sda",
    ]);
  });

  it("不认识的位号什么都不带", () => {
    expect(connected(wiring, ["U9"])).toEqual([]);
  });
});
