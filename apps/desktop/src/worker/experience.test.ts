import { describe, expect, it } from "vitest";
import { lookupExperience } from "./experience";

const part = (mpn: string, lcsc: string[], records: object[]) => ({ mpn, lcsc, records });
const host = (payload: unknown, isError = false) => {
  const calls: unknown[] = [];
  return {
    calls,
    callTool: async (name: string, args: Record<string, unknown>) => {
      calls.push([name, args]);
      return { isError, text: typeof payload === "string" ? payload : JSON.stringify(payload) };
    },
  };
};
const library = {
  parts: [
    part(
      "SHT40-AD1B-R2",
      ["C2909890"],
      [{ level: "board_built", conditions: "3.3 V", samples: "2 块", recordedAtMs: 1 }],
    ),
    part("SHT41-AD1B", ["C1"], [{ level: "problem", conditions: "x", symptom: "漂移", cause: "受潮" }]),
  ],
};

describe("按料号查经验库", () => {
  it("只留料号对得上的；字段换成界面上的叫法", async () => {
    const h = host(library);
    expect(await lookupExperience(h, { lcsc: "C2909890", model: "别的型号" })).toEqual({
      records: [
        {
          mpn: "SHT40-AD1B-R2",
          level: "board_built",
          conditions: "3.3 V",
          at: 1,
          details: [{ label: "能工作的样机", value: "2 块" }],
        },
      ],
    });
    expect(h.calls).toEqual([["nexteda_experience__experience_query", { query: "C2909890", limit: 50 }]]);
  });

  it("没有料号时按完整型号对，不分大小写；对不上就是没有记录", async () => {
    const found = await lookupExperience(host(library), { model: "sht41-ad1b" });
    expect(found.records?.map((r) => r.mpn)).toEqual(["SHT41-AD1B"]);
    expect(await lookupExperience(host(library), { model: "SHT4" })).toEqual({ records: [] });
    expect(await lookupExperience(host({ parts: [] }), { lcsc: "C9" })).toEqual({ records: [] });
  });

  it("查不到和没查成是两回事：出错、读不懂、没东西可查都说原因", async () => {
    expect(await lookupExperience(host("unknown tool", true), { lcsc: "C9" })).toEqual({
      error: "unknown tool",
    });
    expect((await lookupExperience(host({ nope: 1 }), { lcsc: "C9" })).error).toBeTruthy();
    expect((await lookupExperience(host("not json"), { lcsc: "C9" })).error).toBeTruthy();
    expect((await lookupExperience(host(library), {})).error).toContain("查不了");
  });

  it("按料号搜不到、库里那颗是按型号记的：再按型号查一次", async () => {
    const calls: string[] = [];
    const byQuery = {
      callTool: async (_: string, args: Record<string, unknown>) => {
        calls.push(String(args.query));
        const parts =
          args.query === "C77" ? [] : [part("TPS5430", [], [{ level: "datasheet_checked", conditions: "" }])];
        return { isError: false, text: JSON.stringify({ parts }) };
      },
    };
    const found = await lookupExperience(byQuery, { lcsc: "C77", model: "TPS5430" });
    expect(found.records?.map((r) => r.mpn)).toEqual(["TPS5430"]);
    expect(calls).toEqual(["C77", "TPS5430"]);
  });

  it("插件没授权和别的出错分得开：宿主说的、抛出来的都认", async () => {
    // `crates/host/src/plugin_proxy.rs` 的原话
    const text =
      "plugin nexteda.experience tools are not pinned or changed since they were pinned; call plugins_verify_tool_pins";
    const refused = { callTool: async () => ({ isError: true, text }) };
    const thrown = { callTool: async () => Promise.reject(new Error(text)) };
    for (const gate of [refused, thrown])
      expect(await lookupExperience(gate, { lcsc: "C1" })).toEqual({ error: text, unauthorized: true });
    const broken = { callTool: async () => ({ isError: true, text: "integrity check failed" }) };
    expect(await lookupExperience(broken, { lcsc: "C1" })).toEqual({ error: "integrity check failed" });
  });

  it("引脚、封装核对过没有也写出来", async () => {
    const checked = part(
      "AMS1117-3.3",
      ["C6186"],
      [{ level: "datasheet_checked", conditions: "", pinoutChecked: true, footprintChecked: false }],
    );
    const found = await lookupExperience(host({ parts: [checked] }), { lcsc: "C6186" });
    expect(found.records?.[0]?.details).toEqual([
      { label: "引脚定义", value: "核对过" },
      { label: "封装尺寸", value: "没核对" },
    ]);
  });
});
