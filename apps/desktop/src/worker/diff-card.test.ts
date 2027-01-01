import type { HostResourceContents } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import { askedBy, diffOf, MAX_IMAGE_BYTES, MAX_SVG_BYTES } from "./diff-card";

const RUN = "nexteda://run/test_edit/run-7/";
const BEFORE = `${RUN}before.svg`;
const AFTER = `${RUN}after.png`;
const SVG = '<svg xmlns="http://www.w3.org/2000/svg"/>';
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x78]);
const told = (more: object = {}) => ({ by: "改板子", lines: ["新增器件：R1"], ...more });

/** 宿主那头只有这几个资源 */
function host(files: Record<string, HostResourceContents | Error>) {
  const reads: string[] = [];
  return {
    reads,
    async readResourceContents(uri: string) {
      reads.push(uri);
      const file = files[uri];
      if (!file || file instanceof Error) throw file ?? new Error(`missing ${uri}`);
      return file;
    },
  };
}
const pictures = { [BEFORE]: { text: SVG }, [AFTER]: { blob: PNG.toString("base64") } };

describe("确认卡上改了什么", () => {
  it("哪个插件说的都排上卡：每次一段，状态只要最后一次的，图从第一次之前到最后一次之后", async () => {
    const reader = host({ ...pictures, [`${RUN}middle.svg`]: { text: SVG } });
    const card = {
      told: [
        told({ notes: ["小心"], now: ["还差 2 处"], before: BEFORE, after: `${RUN}middle.svg` }),
        told({
          by: "布线",
          lines: ["画了 3 条走线"],
          now: ["都接上了"],
          before: `${RUN}middle.svg`,
          after: AFTER,
        }),
        told({ lines: [], now: undefined }),
      ],
      untold: ["hardware/a.txt"],
    };
    const diff = await diffOf(card, reader);
    expect(diff).toEqual({
      changes: [
        { by: "改板子", lines: ["新增器件：R1"], notes: ["小心"] },
        { by: "布线", lines: ["画了 3 条走线"], notes: [] },
        { by: "改板子", lines: [], notes: [] },
      ],
      now: [],
      untold: ["hardware/a.txt"],
      before: { name: BEFORE, mime: "image/svg+xml", data: Buffer.from(SVG).toString("base64") },
      after: { name: AFTER, mime: "image/png", data: PNG.toString("base64") },
      missing: [],
    });
    expect(reader.reads.sort()).toEqual([AFTER, BEFORE]);
    expect((await diffOf({ ...card, told: card.told.slice(0, 2) }, reader))?.now).toEqual(["都接上了"]);
  });

  it("没人说过、没有图时照实少写；别的确认不管", async () => {
    const reader = host({});
    expect(await diffOf({ told: [], untold: ["a", "b"] }, reader)).toEqual({
      changes: [],
      now: [],
      untold: ["a", "b"],
      missing: [],
    });
    for (const card of [undefined, null, "told", { views: ["3D"] }]) {
      expect(await diffOf(card, reader)).toBeUndefined();
    }
    expect(reader.reads).toEqual([]);
  });

  it("图读不到、太大、不是图时写明原因，别的照出", async () => {
    const big = Buffer.concat([PNG, Buffer.alloc(MAX_IMAGE_BYTES)]).toString("base64");
    const cases: [Record<string, HostResourceContents | Error>, string][] = [
      [{ [BEFORE]: new Error("boom") }, "没有改前的图：boom"],
      [{ [BEFORE]: { text: `<svg>${"x".repeat(MAX_SVG_BYTES)}</svg>` } }, "太大"],
      [{ [BEFORE]: { text: "<html>not a picture</html>" } }, "不是它声称的图片格式"],
      [{ [BEFORE]: { text: "" } }, "文件是空的"],
    ];
    for (const [files, why] of cases) {
      const diff = await diffOf(
        { told: [told({ before: BEFORE, after: AFTER })] },
        host({ ...pictures, ...files }),
      );
      expect(diff?.before, why).toBeUndefined();
      expect(diff?.after, why).toBeDefined();
      expect(diff?.missing.join(), why).toContain(why);
      expect(diff?.changes, why).toHaveLength(1);
    }
    const diff = await diffOf({ told: [told({ after: AFTER })] }, host({ [AFTER]: { blob: big } }));
    expect([diff?.after, diff?.missing.join()]).toEqual([
      undefined,
      expect.stringMatching(/没有改后的图.*太大/),
    ]);
    const text = { blob: Buffer.from("not a picture").toString("base64") };
    const fake = await diffOf({ told: [told({ after: AFTER })] }, host({ [AFTER]: text }));
    expect(fake?.missing.join()).toContain("不是它声称的图片格式");
    expect((await diffOf({ told: [told({ after: AFTER })] }, undefined))?.missing).toHaveLength(1);
  });

  it("宿主不回应时卡照出", async () => {
    const reader = { readResourceContents: () => new Promise<never>(() => {}) };
    const diff = await diffOf({ told: [told({ after: AFTER })] }, reader);
    expect(diff?.missing).toEqual(["没有改后的图：宿主 4 秒内没有回应"]);
  }, 10_000);
});

it("插件请人确认的：写明谁说的，空行不要；别的确认没有这一块", () => {
  const card = { kind: "pluginConfirm", pluginName: "经验库", says: ["记进经验库", "", "  SHT40"] };
  expect(askedBy(card)).toEqual({ by: "经验库", says: ["记进经验库", "  SHT40"] });
  for (const other of [undefined, { told: [] }, { ...card, says: [] }, { ...card, kind: "x" }])
    expect(askedBy(other)).toBeUndefined();
});
