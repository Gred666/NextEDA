import { describe, expect, it } from "vitest";
import { BLOCKED } from "../verification/fixtures";
import {
  badge,
  blindSpots,
  connectionInfo,
  diffSummary,
  evidenceLines,
  isNewlyVerified,
  originLines,
  rowGroups,
  staleNote,
  statusInfo,
  tally,
} from "./derive";
import type { CapabilityRow, CapabilityStatus, CapabilityView } from "./model";
import { ROWS, SCENARIOS } from "./scenarios";

const view = (name: string): Extract<CapabilityView, { kind: "ready" }> => {
  const v = SCENARIOS[name];
  if (v?.kind !== "ready") throw new Error(name);
  return v;
};
const rowOf = (key: string, rows: CapabilityRow[] = ROWS): CapabilityRow => {
  const r = rows.find((x) => x.key === key);
  if (!r) throw new Error(key);
  return r;
};
const iso = (s: string) => `<${s}>`;

describe("状态", () => {
  const statuses: Record<CapabilityStatus["kind"], CapabilityStatus> = {
    undeclared: { kind: "undeclared" },
    declared: { kind: "declared" },
    absent: { kind: "absent", checkedAt: "t" },
    present: { kind: "present" },
    failed: { kind: "failed", build: "b", at: "t", reason: "r" },
    verified: { kind: "verified", build: "b", at: "t" },
  };

  it("只有本机已核是实线形状", () => {
    const solid = Object.entries(statuses).filter(([, s]) => statusInfo(s).shape === "verified");
    expect(solid.map(([kind]) => kind)).toEqual(["verified"]);
  });

  it("探过但没过和还没探过是不同的状态：字和形状都不同", () => {
    const probedFailed = [statuses.absent, statuses.failed].map(statusInfo);
    const notProbed = [statuses.declared, statuses.present].map(statusInfo);
    for (const a of probedFailed)
      for (const b of notProbed) {
        expect(a.label).not.toBe(b.label);
        expect(a.shape).not.toBe(b.shape);
      }
  });

  it("六种状态的字互不相同", () => {
    const labels = Object.values(statuses).map((s) => statusInfo(s).label);
    expect(new Set(labels).size).toBe(labels.length);
  });
});

describe("依据", () => {
  it("已核写构建号和时间，探过没过写原因，没探过写还没跑探针，没声明写清单里没有", () => {
    expect(evidenceLines(rowOf("pcb.read"), iso)).toEqual([
      "声明：@jlceda/pro-api-types",
      "构建 4.1.123.e61f456f · <2026-12-09T14:20:00+08:00> 在本机测过",
    ]);
    expect(evidenceLines(rowOf("drc.detail"), iso).at(-1)).toBe(
      "构建 4.1.123.e61f456f · <2026-12-09T14:20:00+08:00> 探针没过：返回的违规里没有坐标字段",
    );
    expect(evidenceLines(rowOf("export.dsn"), iso).at(-1)).toBe("本机有这个接口，还没跑一致性探针");
    expect(evidenceLines(rowOf("export.ipc2581"), iso).at(-1)).toContain("本机的客户端构建里没有这个接口");
    expect(evidenceLines(rowOf("enclosure.3d"), iso)).toEqual(["适配器的能力清单里没有这一项"]);
    expect(evidenceLines(rowOf("sim.spice"), iso)).toEqual(["声明：doc api"]);
  });
});

describe("顶栏小标记", () => {
  it("已核 n / 用到 m：只数用到的，没用到的不进分母", () => {
    expect(tally(ROWS)).toEqual({ verified: 5, used: 7 });
    expect(badge(SCENARIOS.capability as CapabilityView).text).toBe("嘉立创EDA 4.1.123 · 已核 5 / 用到 7");
  });

  it("用到的没有全部已核时不画实线", () => {
    expect(badge(SCENARIOS.capability as CapabilityView).mark).toEqual({
      family: "capability",
      shape: "present",
    });
  });

  it("用到的全部已核才画实线", () => {
    const report = view("capability").report;
    const allVerified = report.rows.map((r) =>
      r.usedBy.length > 0 ? { ...r, status: { kind: "verified" as const, build: "b", at: "t" } } : r,
    );
    const b = badge({ kind: "ready", report: { ...report, rows: allVerified }, detecting: false });
    expect(b.mark).toEqual({ family: "capability", shape: "verified" });
    expect(b.text).toBe("嘉立创EDA 4.1.123 · 已核 7 / 用到 7");
  });

  it("没用到任何能力：不写 0 / 0", () => {
    const report = view("capability").report;
    const none = report.rows.map((r) => ({ ...r, usedBy: [] }));
    expect(badge({ kind: "ready", report: { ...report, rows: none }, detecting: false }).text).toBe(
      "嘉立创EDA 4.1.123 · 还没有用到的能力",
    );
  });

  it("没连上、没找到：不报旧的数，用 ▲", () => {
    expect(badge(SCENARIOS.capabilityNotConnected as CapabilityView)).toEqual({
      mark: { family: "core", mark: "fail" },
      text: "嘉立创EDA 没连上",
    });
    expect(badge(SCENARIOS.capabilityNotFound as CapabilityView)).toEqual({
      mark: { family: "core", mark: "fail" },
      text: "没找到 嘉立创EDA",
    });
  });

  it("检测中用 ↻", () => {
    expect(badge(SCENARIOS.capabilityDetecting as CapabilityView).mark).toEqual({
      family: "core",
      mark: "progress",
    });
    expect(badge({ kind: "detecting" })).toEqual({
      mark: { family: "core", mark: "progress" },
      text: "正在检测 EDA…",
    });
  });
});

describe("分组和排序", () => {
  it("用到的和没用到的分开；探过没过、没声明排前，已核排后", () => {
    const { used, unused } = rowGroups(ROWS);
    expect(used.map((r) => r.key)).toEqual([
      "drc.detail",
      "enclosure.3d",
      "project.fork",
      "schematic.read",
      "pcb.read",
      "schematic.write",
      "export.fab",
    ]);
    expect(unused.map((r) => r.key)).toEqual(["export.ipc2581", "export.dsn", "sim.spice"]);
  });
});

describe("覆盖矩阵里的盲区", () => {
  it("用 capability 键对上能力行，已覆盖的不算", () => {
    expect(blindSpots("enclosure.3d", BLOCKED.coverage).map((c) => c.pack.id)).toEqual(["assembly"]);
    expect(blindSpots("pcb.read", BLOCKED.coverage)).toEqual([]);
    const full = BLOCKED.coverage.map((c) => ({ ...c, status: "full" as const }));
    expect(blindSpots("enclosure.3d", full)).toEqual([]);
  });

  it("覆盖行指的能力键都在能力表里（点过去不落空）", () => {
    const keys = new Set(ROWS.map((r) => r.key));
    for (const c of BLOCKED.coverage)
      if (c.capability !== undefined) expect(keys.has(c.capability)).toBe(true);
  });
});

describe("连接和来源", () => {
  it("没连上、没找到时下面的状态是旧的", () => {
    expect(connectionInfo({ kind: "connected" })).toMatchObject({ mark: "pass", stale: false });
    expect(connectionInfo({ kind: "notConnected", reason: "x" })).toMatchObject({
      mark: "fail",
      stale: true,
    });
    expect(connectionInfo({ kind: "notFound", reason: "x" })).toMatchObject({ mark: "fail", stale: true });
  });

  it("没连上时说明下面的状态能信到什么程度；连着不说", () => {
    expect(staleNote(view("capability").report)).toBeNull();
    expect(staleNote(view("capabilityNotConnected").report)).toContain("最后一次检测");
    expect(staleNote(view("capabilityNotFound").report)).toContain("还没检测成功过");
  });

  it("来源和信任等级：内置一行；第三方多一行，自报只到声明（D59）", () => {
    expect(originLines({ name: "嘉立创适配器", tier: "builtin" })).toEqual(["嘉立创适配器 · 内置"]);
    expect(originLines({ name: "某某适配器", tier: "thirdParty" })).toEqual([
      "某某适配器 · 第三方",
      "自报只到声明，已核要本机测出",
    ]);
    expect(originLines(null)).toEqual(["—"]);
  });

  it("mock 剧本里声明了的能力都是内置来源", () => {
    for (const v of Object.values(SCENARIOS))
      if (v.kind === "ready") {
        expect(v.report.adapter.origin.tier).toBe("builtin");
        for (const r of v.report.rows) expect(r.origin?.tier ?? "builtin").toBe("builtin");
      }
  });
});

describe("客户端升级差异", () => {
  const upgraded = view("capabilityUpgraded").report;

  it("能力键换成名字，新增、删除、改签名分开", () => {
    expect(diffSummary(upgraded)).toEqual({
      methods: {
        added: ["pcb_Drc.getRuleSet", "pcb_Net.getNetRules"],
        removed: ["sys_Legacy.exportPads"],
        changed: ["pcb_Drc.checkDetailed（多了 includeCoordinates 参数）"],
      },
      newlyVerified: ["官方 DRC 明细（带坐标）"],
      dropped: ["读 PCB"],
    });
    expect(diffSummary(view("capability").report)).toBeNull();
  });

  it("新出现的已核能力标出来，差异和能力行对得上", () => {
    expect(isNewlyVerified(upgraded, "drc.detail")).toBe(true);
    expect(isNewlyVerified(upgraded, "pcb.read")).toBe(false);
    for (const key of upgraded.diff?.newlyVerified ?? [])
      expect(rowOf(key, upgraded.rows).status.kind).toBe("verified");
    for (const key of upgraded.diff?.dropped ?? [])
      expect(rowOf(key, upgraded.rows).status.kind).not.toBe("verified");
  });
});
