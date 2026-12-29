import type { HostMcpGateway, HostResourceContents, HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import {
  APPLY_PCB_TOOL,
  APPLY_TOOL,
  DiffCards,
  DRAW_SCHEMATIC_TOOL,
  describePcbEdit,
  describeSchematicNotes,
  describeSemanticDiff,
  MAX_IMAGE_BYTES,
  MAX_SVG_BYTES,
  PROMOTE_TOOL,
  recordOf,
  workcopyRunId,
} from "./diff-card";

const RUN = "nexteda://run/nexteda_eda_jlceda/run-7/";
const SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>';
const PNG_B64 = Buffer.concat([
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  Buffer.from("x"),
]).toString("base64");

const DIFF = {
  partsAdded: ["R1", "R2"],
  partsRemoved: [],
  partsModified: [{ id: "U1", changes: [{ field: "supplier_part", before: "C100", after: "C200" }] }],
  placementsAdded: [],
  placementsRemoved: [],
  placementsModified: [],
  schematicNetsAdded: ["M0_LINK"],
  schematicNetsRemoved: [],
  schematicNetsModified: [{ net: "GND", addedPins: ["R1.2"], removedPins: ["R5.1"] }],
  pcbNetsAdded: [],
  pcbNetsRemoved: [],
  pcbNetsModified: [],
  viasAdded: [],
  viasRemoved: ["V3"],
  viasModified: [],
};

function applyResult(extra: Record<string, unknown> = {}, links = true): HostToolResult {
  const payload = {
    status: "verified",
    semanticDiff: DIFF,
    pathsRelativeToRunDir: true,
    visuals: {
      before: { outputDir: "before/r", schematicSvg: "before/r/schematic.svg", pcbPdf: "before/r/pcb.pdf" },
      after: { outputDir: "after/r", schematicPng: "after/r/schematic.png" },
    },
    ...extra,
  };
  return {
    isError: false,
    text: JSON.stringify(payload),
    structuredContent: payload,
    ...(links ? { resourceLinks: [{ uri: RUN, name: "run-index.json" }] } : {}),
  };
}

function fakeHost(
  files: Record<string, HostResourceContents | Error>,
  results: Record<string, HostToolResult> = {},
) {
  const reads: string[] = [];
  const host = {
    async listTools() {
      return [];
    },
    async callTool(name: string, _args?: Record<string, unknown>, _options?: { signal?: AbortSignal }) {
      const r = results[name];
      if (!r) throw new Error(`no ${name}`);
      return r;
    },
    async listResources() {
      return [];
    },
    async readResource() {
      return "";
    },
    async readResourceContents(uri: string) {
      reads.push(uri);
      const f = files[uri];
      if (!f) throw new Error(`missing ${uri}`);
      if (f instanceof Error) throw f;
      return f;
    },
    async close() {},
  } satisfies HostMcpGateway;
  return { host, reads };
}

const MANIFEST = "D:\\proj\\.nexteda\\workcopy\\r1\\hardware\\board1\\board1.eprj3";

describe("workcopyRunId", () => {
  it("reads the run id from a workcopy path, either slash style", () => {
    expect(workcopyRunId(MANIFEST)).toBe("r1");
    expect(workcopyRunId("/p/.nexteda/workcopy/run-9/hardware/a/a.eprj3")).toBe("run-9");
    expect(workcopyRunId("/p/hardware/a/a.eprj3")).toBeUndefined();
    expect(workcopyRunId(42)).toBeUndefined();
  });
});

describe("describeSemanticDiff", () => {
  it("says what changed in plain words and skips categories that did not change", () => {
    const sections = describeSemanticDiff(DIFF);
    expect(sections).toEqual([
      { title: "器件", lines: ["新增器件：R1、R2", "改了器件 U1：料号 C100 → C200"] },
      { title: "原理图网络", lines: ["新增网络：M0_LINK", "网络 GND：接上 R1.2，断开 R5.1"] },
      { title: "过孔", lines: ["删除过孔：V3"] },
    ]);
    expect(describeSemanticDiff({})).toEqual([]);
  });

  it("caps long name lists and long modified lists", () => {
    const many = Array.from({ length: 30 }, (_, i) => `R${i}`);
    const [parts] = describeSemanticDiff({ partsAdded: many });
    expect(parts?.lines).toEqual([`新增器件：${many.slice(0, 12).join("、")} 等共 30 个`]);
    const mods = Array.from({ length: 15 }, (_, i) => ({
      id: `C${i}`,
      changes: [{ field: "x", before: 1, after: 2 }],
    }));
    const [placed] = describeSemanticDiff({ placementsModified: mods });
    expect(placed?.lines).toHaveLength(13);
    expect(placed?.lines.at(-1)).toBe("另有 3 个摆放有改动，未逐个列出");
  });

  it("shows odd values without throwing", () => {
    const [s] = describeSemanticDiff({
      partsModified: [
        {
          id: "U9",
          changes: [
            { field: "weird", before: null, after: { a: 1 } },
            { field: "x", before: "", after: 2 },
          ],
        },
      ],
    });
    expect(s?.lines).toEqual(['改了器件 U9：weird 无 → {"a":1}；x 空 → 2']);
  });

  it("explains removing parts and disconnecting pins in plain Chinese", () => {
    const sections = describeSemanticDiff({
      partsAdded: ["R2"],
      partsRemoved: ["R9"],
      schematicNetsAdded: ["CC2"],
      schematicNetsRemoved: ["OLD_NET"],
      schematicNetsModified: [{ net: "CC1", addedPins: [], removedPins: ["J1.B5"] }],
    });
    expect(sections).toEqual([
      { title: "器件", lines: ["新增器件：R2", "删除器件：R9"] },
      {
        title: "原理图网络",
        lines: ["新增网络：CC2", "删除网络：OLD_NET", "网络 CC1：断开 J1.B5"],
      },
    ]);
  });
});

describe("describeSchematicNotes", () => {
  it("translates removal side-effect warnings and openEnds into plain Chinese without duplicates", () => {
    const notes = describeSchematicNotes({
      warnings: [
        "J1.A5 is left alone on net CC1",
        "R2.1 is left unconnected",
        "R3 is removed and placed anew: the PCB sees a different part",
        "dangling wire left at (120, 100)",
      ],
      openEnds: {
        singlePinNets: { CC1: ["J1.A5"], AUX: ["U1.4"] },
        danglingWires: ["w7"],
        unconnectedPins: ["R2.1 (1)", "U1.9 (IO3)"],
      },
    });
    expect(notes).toEqual([
      "注意：网络 CC1 只剩 J1.A5 一个引脚。",
      "注意：R2.1 断开后没有接到任何网络。",
      "注意：R3 是删掉重放的，更新到 PCB 时会被当成新器件。",
      "注意：在 (120, 100) 处留下悬空线。",
      "改完读回：单脚网络 AUX（U1.4），悬空线 1 根（w7），未接引脚 U1.9 (IO3)。",
    ]);
  });

  it("emits nothing when warnings and openEnds are clean", () => {
    expect(
      describeSchematicNotes({
        warnings: [],
        openEnds: { singlePinNets: {}, danglingWires: [], unconnectedPins: [] },
      }),
    ).toEqual([]);
  });

  it("attaches schematic side-effect notes to the promote decision card", async () => {
    const payload = {
      status: "verified",
      semanticDiff: {
        partsRemoved: ["R2"],
        schematicNetsModified: [{ net: "CC2", addedPins: [], removedPins: ["R2.1"] }],
      },
      warnings: ["J1.B5 is left alone on net CC2"],
      openEnds: { singlePinNets: { CC2: ["J1.B5"] }, danglingWires: ["w9"], unconnectedPins: [] },
      visuals: { before: null, after: null },
    };
    const editResult: HostToolResult = {
      isError: false,
      text: JSON.stringify(payload),
      structuredContent: payload,
    };
    const { host } = fakeHost(
      {},
      { [DRAW_SCHEMATIC_TOOL]: editResult, [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    const wrapped = cards.wrap(host);
    await wrapped.callTool(DRAW_SCHEMATIC_TOOL, { workcopyManifest: MANIFEST });
    let diff: Awaited<ReturnType<DiffCards["forConfirmation"]>>;
    const original = host.callTool.bind(host);
    host.callTool = async (name, a, o) => {
      if (name === PROMOTE_TOOL) diff = await cards.forConfirmation({ tool: PROMOTE_TOOL, message: "r1" });
      return original(name, a, o);
    };
    await wrapped.callTool(PROMOTE_TOOL, { runId: "r1" });
    expect(diff?.sections).toEqual([
      { title: "器件", lines: ["删除器件：R2"] },
      { title: "原理图网络", lines: ["网络 CC2：断开 R2.1"] },
    ]);
    expect(diff?.notes).toContain("注意：网络 CC2 只剩 J1.B5 一个引脚。");
    expect(diff?.notes).toContain("改完读回：悬空线 1 根（w9）。");
  });

  it("reads open ends back from the last schematic edit only", async () => {
    const payload: Record<string, unknown> = {
      status: "verified",
      semanticDiff: { partsRemoved: ["R2"] },
      openEnds: { singlePinNets: { CC2: ["J1.B5"] }, unconnectedPins: [] },
      visuals: { before: null, after: null },
    };
    const editResult: HostToolResult = { isError: false, text: "", structuredContent: payload };
    const { host } = fakeHost({}, { [DRAW_SCHEMATIC_TOOL]: editResult });
    const cards = new DiffCards();
    cards.attach(host);
    const wrapped = cards.wrap(host);
    await wrapped.callTool(DRAW_SCHEMATIC_TOOL, { workcopyManifest: MANIFEST });
    // The second edit reconnects the pin: what the first one read back is no longer true.
    payload.semanticDiff = { partsAdded: ["R3"] };
    payload.openEnds = { singlePinNets: {}, unconnectedPins: [] };
    await wrapped.callTool(DRAW_SCHEMATIC_TOOL, { workcopyManifest: MANIFEST });
    let diff: Awaited<ReturnType<DiffCards["forConfirmation"]>>;
    host.callTool = async () => {
      diff = await cards.forConfirmation({ tool: PROMOTE_TOOL, message: "r1" });
      return { isError: false, text: "{}" };
    };
    await wrapped.callTool(PROMOTE_TOOL, { runId: "r1" });
    expect(diff?.applies).toBe(2);
    expect(diff?.notes.join()).not.toContain("改完读回");
  });
});

describe("recordOf", () => {
  it("keeps verified applies with their relative render paths and the run prefix", () => {
    const r = recordOf(applyResult());
    expect(r).toMatchObject({
      before: "before/r/schematic.svg",
      after: "after/r/schematic.png",
      runPrefix: RUN,
    });
  });

  it("ignores failures, unknown outcomes and diffs without a verified status", () => {
    expect(recordOf({ isError: true, text: "{}" })).toBeUndefined();
    expect(recordOf(applyResult({ status: "unknown_outcome" }))).toBeUndefined();
    expect(recordOf({ isError: false, text: "not json" })).toBeUndefined();
    expect(recordOf(applyResult({ semanticDiff: undefined }))).toBeUndefined();
  });

  it("refuses paths that are not plain relative paths inside the run directory", () => {
    for (const bad of ["../x.svg", "/abs/x.svg", "C:\\x.svg", "a//b.svg", "a/%2e%2e/b.svg", "a/b.svg?x=1"]) {
      const r = recordOf(applyResult({ visuals: { before: { schematicSvg: bad }, after: {} } }));
      expect(r?.before, bad).toBeUndefined();
    }
    // 宿主没给相对路径（没有运行目录）：路径是工程里的绝对路径，读不了，不当成资源
    expect(recordOf(applyResult({ pathsRelativeToRunDir: false }))?.before).toBeUndefined();
  });
});

describe("DiffCards", () => {
  const apply = { [APPLY_TOOL]: applyResult() };

  async function promote(
    cards: DiffCards,
    host: HostMcpGateway,
    args: Record<string, unknown>,
    message = "m",
  ) {
    // 转正调用进行中，宿主发来确认：确认请求在 callTool 里到达
    const wrapped = cards.wrap(host);
    let seen: Awaited<ReturnType<DiffCards["forConfirmation"]>>;
    const original = host.callTool.bind(host);
    host.callTool = async (name, a, o) => {
      if (name === PROMOTE_TOOL) seen = await cards.forConfirmation({ tool: PROMOTE_TOOL, message });
      return original(name, a, o);
    };
    await wrapped.callTool(PROMOTE_TOOL, args);
    return seen;
  }

  it("attaches the semantic diff and both images to a promote confirmation", async () => {
    const { host, reads } = fakeHost(
      {
        [`${RUN}before/r/schematic.svg`]: { text: SVG, mimeType: "image/svg+xml" },
        [`${RUN}after/r/schematic.png`]: { blob: PNG_B64, mimeType: "image/png" },
      },
      { ...apply, [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    const wrapped = cards.wrap(host);
    await wrapped.callTool(APPLY_TOOL, { workcopyManifest: MANIFEST, render: true });
    const diff = await promote(cards, host, { runId: "r1" });
    expect(diff?.applies).toBe(1);
    expect(diff?.unchanged).toBe(false);
    expect(diff?.sections.map((s) => s.title)).toEqual(["器件", "原理图网络", "过孔"]);
    expect(diff?.before).toEqual({
      name: "before/r/schematic.svg",
      mime: "image/svg+xml",
      data: Buffer.from(SVG).toString("base64"),
    });
    expect(diff?.after).toMatchObject({ mime: "image/png", data: PNG_B64 });
    expect(diff?.notes).toEqual([]);
    // 只读了宿主的运行目录资源，没有别的外联
    expect(reads.sort()).toEqual([`${RUN}after/r/schematic.png`, `${RUN}before/r/schematic.svg`]);
    // 转正调用结束后不再认它：之后一条对不上任何进行中调用的确认，不会拿到上一次的 Diff
    expect((await cards.forConfirmation({ tool: PROMOTE_TOOL, message: "迟到的确认" }))?.applies).toBe(0);
  });

  it("says plainly when the workcopy never went through a JLCEDA edit", async () => {
    const { host } = fakeHost({}, { [PROMOTE_TOOL]: { isError: false, text: "{}" } });
    const cards = new DiffCards();
    cards.attach(host);
    const diff = await promote(cards, host, { runId: "r1" });
    expect(diff).toMatchObject({ applies: 0, sections: [] });
    expect(diff?.before).toBeUndefined();
    expect(diff?.notes[0]).toContain("没有经过嘉立创改图工具");
  });

  it("keeps another workcopy's edits out of this card", async () => {
    const { host } = fakeHost({}, { ...apply, [PROMOTE_TOOL]: { isError: false, text: "{}" } });
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    const diff = await promote(cards, host, { runId: "r2" });
    expect(diff?.applies).toBe(0);
  });

  it("with two promotes in flight picks the one the host's question names, and none when it cannot tell", async () => {
    const { host } = fakeHost({}, { ...apply });
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    let release = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    host.callTool = async () => {
      await gate;
      return { isError: false, text: "{}" };
    };
    const wrapped = cards.wrap(host);
    const flights = [
      wrapped.callTool(PROMOTE_TOOL, { runId: "r1" }),
      wrapped.callTool(PROMOTE_TOOL, { runId: "r2" }),
    ];
    const ask = (message: string) => cards.forConfirmation({ tool: PROMOTE_TOOL, message });
    expect((await ask("把工作副本 r1 转正"))?.applies).toBe(1);
    expect((await ask("把工作副本 r2 转正"))?.applies).toBe(0);
    expect((await ask("把工作副本 zz 转正"))?.applies).toBe(0);
    release();
    await Promise.all(flights);
  });

  it("shows a drawn schematic like any other edit", async () => {
    const { host } = fakeHost(
      {},
      { ...apply, [DRAW_SCHEMATIC_TOOL]: applyResult(), [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(DRAW_SCHEMATIC_TOOL, { workcopyManifest: MANIFEST });
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    expect((await promote(cards, host, { runId: "r1" }))?.applies).toBe(2);
  });

  it("only believes the official plugin's tool", async () => {
    const { host } = fakeHost(
      {},
      { other__jlceda_apply_changes: applyResult(), [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool("other__jlceda_apply_changes", { workcopyManifest: MANIFEST });
    expect((await promote(cards, host, { runId: "r1" }))?.applies).toBe(0);
  });

  it("is no business of other confirmations", async () => {
    const cards = new DiffCards();
    expect(
      await cards.forConfirmation({ tool: "workspace_reclaim_from_user", message: "m" }),
    ).toBeUndefined();
    expect(await cards.forConfirmation({ message: "m" })).toBeUndefined();
  });

  it("reports missing, unreadable, oversized and fake images instead of leaving a blank", async () => {
    const huge = "x".repeat(MAX_SVG_BYTES + 1);
    const cases: [string, HostResourceContents | Error, string][] = [
      ["unreadable", new Error("boom"), "boom"],
      ["oversized", { text: `<svg>${huge}</svg>` }, "太大"],
      ["fake", { text: "<html>not a picture</html>" }, "不是它声称的图片格式"],
      ["empty", { text: "" }, "文件是空的"],
    ];
    for (const [label, content, expected] of cases) {
      const { host } = fakeHost(
        { [`${RUN}before/r/schematic.svg`]: content, [`${RUN}after/r/schematic.png`]: { blob: PNG_B64 } },
        { ...apply, [PROMOTE_TOOL]: { isError: false, text: "{}" } },
      );
      const cards = new DiffCards();
      cards.attach(host);
      await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
      const diff = await promote(cards, host, { runId: "r1" });
      expect(diff?.before, label).toBeUndefined();
      expect(diff?.after, label).toBeDefined();
      expect(diff?.notes.join("\n"), label).toContain(`没有改前渲染图：`);
      expect(diff?.notes.join("\n"), label).toContain(expected);
      expect(diff?.sections.length, label).toBeGreaterThan(0);
    }
  });

  it("caps PNG renders lower than SVG ones", async () => {
    const big = Buffer.concat([Buffer.from(PNG_B64, "base64"), Buffer.alloc(MAX_IMAGE_BYTES)]).toString(
      "base64",
    );
    const { host } = fakeHost(
      {
        [`${RUN}before/r/schematic.svg`]: { text: "<svg></svg>" },
        [`${RUN}after/r/schematic.png`]: { blob: big },
      },
      { ...apply, [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    const diff = await promote(cards, host, { runId: "r1" });
    expect(diff?.after).toBeUndefined();
    expect(diff?.notes.join("\n")).toContain("太大");
  });

  it("says so when the edit did not ask for renders", async () => {
    const noRender = applyResult({ visuals: { before: null, after: null } });
    const { host } = fakeHost({}, { [APPLY_TOOL]: noRender, [PROMOTE_TOOL]: { isError: false, text: "{}" } });
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    const diff = await promote(cards, host, { runId: "r1" });
    expect(diff?.notes.join("\n")).toContain("改图时没有请求渲染图");
    expect(diff?.sections.length).toBeGreaterThan(0);
  });

  it("gives up on images when the host does not answer in time", async () => {
    const { host } = fakeHost({}, { ...apply, [PROMOTE_TOOL]: { isError: false, text: "{}" } });
    host.readResourceContents = () => new Promise<never>(() => {});
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    const started = Date.now();
    const diff = await promote(cards, host, { runId: "r1" });
    expect(Date.now() - started).toBeLessThan(6000);
    expect(diff?.notes.join("\n")).toContain("4 秒内没有回应");
    expect(diff?.sections.length).toBeGreaterThan(0);
  }, 10_000);

  it("writes several edits one after another, with first before and last after", async () => {
    const second = applyResult({
      semanticDiff: {
        ...DIFF,
        partsAdded: ["R9"],
        partsModified: [],
        schematicNetsAdded: [],
        schematicNetsModified: [],
        viasRemoved: [],
      },
      visuals: {
        before: { schematicSvg: "before/s2/schematic.svg" },
        after: { schematicSvg: "after/s2/schematic.svg" },
      },
    });
    const { host, reads } = fakeHost(
      {
        [`${RUN}before/r/schematic.svg`]: { text: SVG },
        [`${RUN}after/s2/schematic.svg`]: { text: SVG },
      },
      { [APPLY_TOOL]: applyResult(), [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    const wrapped = cards.wrap(host);
    await wrapped.callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    (host as unknown as { callTool: unknown }).callTool = async (name: string) =>
      name === APPLY_TOOL ? second : { isError: false, text: "{}" };
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    const diff = await promote(cards, host, { runId: "r1" });
    expect(diff?.applies).toBe(2);
    expect(diff?.sections.map((s) => s.title)).toContain("第 2 次改图 · 器件");
    expect(diff?.sections.map((s) => s.title)).toContain("第 1 次改图 · 过孔");
    expect(diff?.notes[0]).toContain("改过 2 次图");
    expect(reads.sort()).toEqual([`${RUN}after/s2/schematic.svg`, `${RUN}before/r/schematic.svg`]);
  });

  it("reports an edit that changed nothing", async () => {
    const empty = applyResult({ semanticDiff: {}, visuals: { before: null, after: null } });
    const { host } = fakeHost({}, { [APPLY_TOOL]: empty, [PROMOTE_TOOL]: { isError: false, text: "{}" } });
    const cards = new DiffCards();
    cards.attach(host);
    await cards.wrap(host).callTool(APPLY_TOOL, { workcopyManifest: MANIFEST });
    const diff = await promote(cards, host, { runId: "r1" });
    expect(diff).toMatchObject({ applies: 1, unchanged: true, sections: [] });
  });

  it("passes every other call and property through untouched", async () => {
    const { host } = fakeHost({}, { workspace_status: { isError: false, text: "ok" } });
    const wrapped = new DiffCards().wrap(host);
    expect(await wrapped.callTool("workspace_status", {})).toEqual({ isError: false, text: "ok" });
    expect(await wrapped.listTools()).toEqual([]);
  });
});

describe("改 PCB 的那一次", () => {
  const EDIT = {
    workcopyManifest: MANIFEST,
    updateFromSchematic: true,
    layerCount: 4,
    outline: { rect: [0, 0, 1968.5, 1181.1], radius: 40 },
    remove: { nets: ["GND"], ids: ["t1", "t2"] },
    netClasses: [{ name: "PWR", nets: ["+3V3", "VBUS"], trackWidth: 20, clearance: 8 }],
    tracks: [
      {
        net: "I2C_SDA",
        layer: "TOP",
        width: 10,
        path: [
          [0, 0],
          [1, 1],
        ],
      },
      {
        net: "I2C_SDA",
        layer: "TOP",
        width: 10,
        path: [
          [1, 1],
          [2, 2],
        ],
      },
    ],
    vias: [{ net: "GND", x: 1, y: 1, hole: 12, diameter: 24 }],
    pours: [
      {
        net: "GND",
        layer: "BOTTOM",
        path: [
          [0, 0],
          [1, 0],
          [1, 1],
        ],
      },
    ],
    keepouts: [
      {
        layer: "MULTI",
        path: [
          [0, 0],
          [1, 0],
          [1, 1],
        ],
        rules: ["noTracks"],
      },
    ],
  };
  const payload = {
    status: "verified",
    semanticDiff: {
      placementsAdded: ["C7"],
      placementsModified: [{ id: "U1", changes: [{ field: "x", before: 1, after: 2 }] }],
      pcbNetsAdded: ["I2C_SDA"],
    },
    counts: {
      before: { layers: 2, tracks: 0, vias: 0, pours: 0, keepouts: 0 },
      after: { layers: 4, tracks: 34, vias: 1, pours: 1, keepouts: 0 },
    },
    drcViolations: { before: 0, after: 2 },
    newViolations: [{ rule: "a" }, { rule: "b" }],
    unrouted: { connections: 3, nets: {} },
    warnings: ["the GND pour on BOTTOM has no copper"],
    visuals: { before: { schematicSvg: "before/r/schematic.svg" }, after: {} },
    pathsRelativeToRunDir: true,
  };
  const result: HostToolResult = {
    isError: false,
    text: JSON.stringify(payload),
    structuredContent: payload,
    resourceLinks: [{ uri: RUN, name: "run-index.json" }],
  };

  it("板框、摆放、走线、铺铜用普通话写出来，读回的数量和检查结果在说明里，不取原理图渲染图", async () => {
    const { host, reads } = fakeHost(
      {},
      { [APPLY_PCB_TOOL]: result, [PROMOTE_TOOL]: { isError: false, text: "{}" } },
    );
    const cards = new DiffCards();
    cards.attach(host);
    const wrapped = cards.wrap(host);
    await wrapped.callTool(APPLY_PCB_TOOL, EDIT);
    let diff: Awaited<ReturnType<DiffCards["forConfirmation"]>>;
    const original = host.callTool.bind(host);
    host.callTool = async (name, args, options) => {
      if (name === PROMOTE_TOOL) diff = await cards.forConfirmation({ tool: PROMOTE_TOOL, message: "r1" });
      return original(name, args, options);
    };
    await wrapped.callTool(PROMOTE_TOOL, { runId: "r1" });
    expect(diff?.applies).toBe(1);
    expect(diff?.sections).toEqual([
      {
        title: "PCB",
        lumped: true,
        lines: [
          "把原理图里的新器件和网络更新到 PCB",
          "铜层改为 4 层",
          "板框改为 50 × 30 mm",
          "器件放上板：C7",
          "移动了器件：U1",
          "删掉这些网络的走线和过孔：GND",
          "删掉 2 处走线、过孔、铺铜或禁布区",
          "网络 +3V3、VBUS 的规则：线宽 20 mil，间距 8 mil",
          "画了 2 条走线：I2C_SDA",
          "打了 1 个过孔：GND",
          "铺铜：GND（底层）",
          "加了 1 个禁布区",
        ],
      },
      { title: "PCB 网络", lines: ["新增网络：I2C_SDA"] },
    ]);
    expect(diff?.notes).toEqual([
      "改完读回：铜层 2 → 4 层，走线 0 → 34 段，过孔 0 → 1 个，铺铜 0 → 1 块。",
      "规则检查的问题 0 → 2 处，其中 2 处是这次新出现的，还有 3 处连线没接上。",
      "注意：底层的 GND 铺铜是空的。",
      "PCB 的改动没有能在这里看的图（嘉立创只能导出 PDF）。",
    ]);
    expect(diff?.before).toBeUndefined();
    expect(reads).toEqual([]);
  });

  it("网络规则很多时，没逐条写出的也说出来，不悄悄丢掉", () => {
    const netClasses = Array.from({ length: 14 }, (_, i) => ({
      name: `C${i + 1}`,
      nets: [`N${i + 1}`],
      clearance: 6,
    }));
    const { sections } = describePcbEdit({ netClasses }, { status: "verified", semanticDiff: {} });
    const lines = sections[0]?.lines ?? [];
    expect(lines.filter((l) => l.startsWith("网络 N"))).toHaveLength(12);
    expect(lines.at(-1)).toBe("另外还设了 2 类网络规则：C13、C14");
  });

  it("撤回了、状态未知的不记", () => {
    for (const status of ["rolled_back", "unknown_outcome"]) {
      const bad = { ...payload, status };
      expect(
        recordOf({ ...result, text: JSON.stringify(bad), structuredContent: bad }, EDIT),
      ).toBeUndefined();
    }
  });
});
