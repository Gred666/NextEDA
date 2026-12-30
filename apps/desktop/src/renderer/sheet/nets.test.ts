// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { type Drawing, isGround, pinNets, readDrawing } from "./nets";

const drawing = (part: Partial<Drawing>): Drawing => ({
  wires: [],
  pins: new Map(),
  flags: [],
  labels: [],
  dots: [],
  ...part,
});
const r1 = (...pins: Drawing["pins"] extends Map<string, (infer P)[]> ? P[] : never) =>
  new Map([["R1", pins]]);
const nets = (d: Drawing) => pinNets(d).get("R1");

describe("每只引脚接到哪个网络", () => {
  it("导线上的网络名、电源符号和地符号；顺着同一个端点接下去的导线算同一段", () => {
    const d = drawing({
      pins: r1({ no: "1", at: [0, 0] }, { no: "2", at: [100, 0] }, { no: "3", at: [200, 0] }),
      wires: [
        [
          [0, 0],
          [0, 10],
        ],
        [
          [0, 10],
          [20, 10],
        ],
        [
          [100, 0],
          [100, 10],
        ],
        [
          [200, 0],
          [200, 10],
        ],
      ],
      labels: [{ name: "I2C_SDA", at: [15, 10] }],
      flags: [
        { name: "+3V3", at: [100, 10] },
        { ground: true, at: [200, 10] },
      ],
    });
    expect(nets(d)).toEqual([
      { no: "1", net: "I2C_SDA" },
      { no: "2", net: "+3V3" },
      { no: "3", net: "地" },
    ]);
  });

  it("说不准的不说：没名字、两个名字、地符号和别的名字在一起、什么都没接", () => {
    const d = drawing({
      pins: r1(
        { no: "1", at: [0, 0] },
        { no: "2", at: [100, 0] },
        { no: "3", at: [200, 0] },
        { no: "4", at: [300, 0] },
      ),
      wires: [
        [
          [0, 0],
          [0, 10],
        ],
        [
          [100, 0],
          [100, 40],
        ],
        [
          [200, 0],
          [200, 10],
        ],
      ],
      labels: [
        { name: "A", at: [100, 10] },
        { name: "B", at: [100, 20] },
        { name: "VBUS", at: [200, 5] },
      ],
      flags: [{ ground: true, at: [200, 10] }],
    });
    expect(nets(d)).toEqual([{ no: "1" }, { no: "2" }, { no: "3" }, { no: "4" }]);
  });

  it("地符号和带 GND 的名字在一起，说名字", () => {
    const d = drawing({
      pins: r1({ no: "1", at: [0, 0] }),
      wires: [
        [
          [0, 0],
          [0, 10],
        ],
      ],
      labels: [{ name: "AGND", at: [0, 5] }],
      flags: [{ ground: true, at: [0, 10] }],
    });
    expect(nets(d)).toEqual([{ no: "1", net: "AGND" }]);
  });

  it("打了叉又什么都没接是悬空；打了叉却接着东西，不说", () => {
    const d = drawing({
      pins: r1({ no: "1", at: [0, 0], nc: true }, { no: "2", at: [100, 0], nc: true }),
      wires: [
        [
          [100, 0],
          [100, 10],
        ],
      ],
      labels: [{ name: "A", at: [100, 5] }],
    });
    expect(nets(d)).toEqual([{ no: "1", open: true }, { no: "2" }]);
  });

  const cross = (extra: Partial<Drawing>) =>
    drawing({
      pins: r1({ no: "1", at: [0, 10] }, { no: "2", at: [10, 0] }),
      wires: [
        [
          [0, 10],
          [20, 10],
        ],
        [
          [10, 0],
          [10, 20],
        ],
      ],
      labels: [
        { name: "A", at: [5, 10] },
        { name: "B", at: [10, 15] },
      ],
      ...extra,
    });

  it("两根线交叉、没有节点：各是各的", () => {
    expect(nets(cross({}))).toEqual([
      { no: "1", net: "A" },
      { no: "2", net: "B" },
    ]);
  });

  it("交叉处有节点：接上了，两个名字就都不说", () => {
    expect(nets(cross({ dots: [[10, 10]] }))).toEqual([{ no: "1" }, { no: "2" }]);
  });

  const tee = (dots: Drawing["dots"]) =>
    drawing({
      pins: r1({ no: "1", at: [0, 0] }, { no: "2", at: [10, 20] }),
      wires: [
        [
          [0, 0],
          [20, 0],
        ],
        [
          [10, 0],
          [10, 20],
        ],
      ],
      labels: [{ name: "A", at: [5, 0] }],
      dots,
    });

  it("线头搭在另一根线中间：有节点才算接上，没有节点两边都不说", () => {
    expect(nets(tee([[10, 0]]))).toEqual([
      { no: "1", net: "A" },
      { no: "2", net: "A" },
    ]);
    expect(nets(tee([]))).toEqual([{ no: "1" }, { no: "2" }]);
  });

  it("网络名正落在两段不相连的线的交点上：分不清归谁，都不说", () => {
    const d = cross({ labels: [{ name: "A", at: [10, 10] }] });
    expect(nets(d)).toEqual([{ no: "1" }, { no: "2" }]);
  });

  it("网络名被拖到别人的线上：落在哪根和跟着哪根对不上，两根都不说；跟着的那根和落的这根连着就照说", () => {
    const d = drawing({
      pins: r1({ no: "1", at: [0, 0] }, { no: "2", at: [0, 50] }, { no: "3", at: [90, 0] }),
      wires: [
        [
          [0, 0],
          [40, 0],
        ],
        [
          [0, 50],
          [40, 50],
        ],
        [
          [90, 0],
          [90, 20],
        ],
        [
          [90, 20],
          [120, 20],
        ],
      ],
      labels: [
        { name: "SDA", at: [20, 0], wire: 0 },
        { name: "SCL", at: [30, 0], wire: 1 },
        { name: "EN", at: [100, 20], wire: 2 },
      ],
    });
    expect(nets(d)).toEqual([{ no: "1" }, { no: "2" }, { no: "3", net: "EN" }]);
    const moved = drawing({ ...d, labels: [{ name: "SCL", at: [20, 0], wire: 1 }] });
    expect(nets(moved)).toEqual([{ no: "1" }, { no: "2" }, { no: "3" }]);
  });

  it("离导线一点的文字不是网络名", () => {
    const d = drawing({
      pins: r1({ no: "1", at: [0, 0] }),
      wires: [
        [
          [0, 0],
          [20, 0],
        ],
      ],
      labels: [{ name: "说明", at: [10, -2] }],
    });
    expect(nets(d)).toEqual([{ no: "1" }]);
  });

  it("同一个位号的几个单元里同号引脚：接得一样只算一次，不一样就不说", () => {
    const d = drawing({
      pins: r1(
        { no: "7", at: [0, 0] },
        { no: "7", at: [100, 0] },
        { no: "8", at: [200, 0] },
        { no: "8", at: [300, 0] },
      ),
      flags: [
        { name: "V", at: [0, 0] },
        { name: "V", at: [100, 0] },
        { name: "V", at: [200, 0] },
        { name: "W", at: [300, 0] },
      ],
    });
    expect(nets(d)).toEqual([{ no: "7", net: "V" }, { no: "8" }]);
  });

  it("空导线和残缺横线的符号不会抛异常", () => {
    const d = drawing({
      pins: r1({ no: "1", at: [0, 0] }),
      wires: [
        [],
        [[0, 0]],
        [
          [0, 0],
          [0, 10],
        ],
      ],
      labels: [{ name: "VCC", at: [0, 5] }],
    });
    expect(nets(d)).toEqual([{ no: "1", net: "VCC" }]);
    expect(
      isGround(
        [
          [0, 0],
          [0, 10],
        ],
        [
          [],
          [[0, 10]],
          [
            [-6, 10],
            [6, 10],
          ],
        ],
      ),
    ).toBe(false);
    // 零长度引脚不能把任意三条线段误认成地符号
    expect(
      isGround(
        [
          [0, 0],
          [0, 0],
        ],
        [
          [
            [-10, 0],
            [10, 0],
          ],
          [
            [-6, 4],
            [6, 4],
          ],
          [
            [-2, 8],
            [2, 8],
          ],
        ],
      ),
    ).toBe(false);
  });
});

describe("从导出图里读引脚", () => {
  it("接线的那头是引脚线的起点，引脚号是线旁边的字，非连接叉读得出", () => {
    const svg = new DOMParser().parseFromString(
      '<svg xmlns="http://www.w3.org/2000/svg"><g c_partid="part"><g c_partid="part_pin">' +
        '<path/><text x="5" y="1">7</text><text x="30" y="0">EN</text><g c_partid="noconnect"/></g></g></svg>',
      "image/svg+xml",
    ).documentElement as unknown as SVGSVGElement;
    // jsdom 没有排版引擎：这根引脚线从 (0, 0) 到 (10, 0)
    Object.assign(svg.querySelector("path") as object, {
      getTotalLength: () => 10,
      getPointAtLength: (x: number) => ({ x, y: 0 }),
    });
    const part = { ref: "U1", groups: [svg.querySelector('[c_partid="part"]') as Element] };
    const read = readDrawing(svg, new Map([["U1", part as never]]), () => (x, y) => [x, y]);
    expect(read.pins.get("U1")).toEqual([{ at: [0, 0], no: "7", nc: true }]);
  });
});
