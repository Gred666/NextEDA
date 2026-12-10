import { describe, expect, it } from "vitest";
import {
  type Coverage,
  type Finding,
  type ObjectRef,
  RpcErrorCode,
  type VerificationReport,
  type VerificationReportResult,
} from "../../protocol/generated";
import { failureView, NO_PROJECT, resultView } from "./adapt";
import { gateLine } from "./derive";
import { type PanelView, REPORT_SCOPE } from "./model";

const located = (objectId: string, sheetOrLayer: string): ObjectRef => ({
  locatable: true,
  adapterId: "jlc",
  objectId,
  sheetOrLayer,
  kind: "component",
  label: "U2",
});

const finding = (f: Partial<Finding> & Pick<Finding, "id" | "state">): Finding => ({
  ruleId: "power.ldo-dropout",
  ruleVersion: "1.0.0",
  packId: "power",
  severity: "error",
  reason: "压差不够",
  objects: [],
  ruleSources: [],
  factSources: [],
  blocksGate: false,
  waivable: false,
  ...f,
});

const failing = finding({
  id: "f1",
  state: "fail",
  objects: [
    located("u2", "sch-1"),
    located("pcb-u2", "top"),
    { locatable: false, adapterId: "jlc", objectId: "d2", kind: "component", label: "D2" },
  ],
  measurement: { unit: "V", value: 0.3, limit: 0.45, margin: -0.15 },
  blocksGate: true,
  waivable: true,
});

const report = (over: Partial<VerificationReport> = {}): VerificationReport => ({
  projectId: "pr1",
  snapshotHash: "snap1",
  revision: "r1",
  engineVersion: "0.1.0",
  packs: { power: "1.0.0" },
  derivers: {},
  standing: { kind: "current" },
  gate: {
    verdict: "fail",
    unwaivedFailures: ["f1"],
    gatingInsufficient: [],
    coverageGaps: [{ scope: "rule", packId: "assembly", ruleId: "assembly.enclosure-3d" }],
    requiredPacksDisabled: [{ packId: "emc" }],
  },
  findings: [failing],
  coverage: [
    { ref: { scope: "pack", packId: "power" }, required: true, status: "full", reason: "全部规则都跑了" },
    {
      ref: { scope: "rule", packId: "assembly", ruleId: "assembly.enclosure-3d" },
      required: true,
      status: "blind",
      reason: "适配器不支持 3D 外壳",
    },
    { ref: { scope: "pack", packId: "emc" }, required: true, status: "disabled", reason: "用户关掉了" },
  ],
  ...over,
});

const ready = (r: VerificationReport): VerificationReportResult => ({ status: "ready", report: r });
const readyReport = (view: PanelView) => {
  if (view.kind !== "ready") throw new Error(`不是 ready：${view.kind}`);
  return view.report;
};

describe("报告", () => {
  it("发现照搬核心给的结论、挡不挡、能不能豁免和测量，包和规则先用 ID 当名字", () => {
    const [f] = readyReport(resultView(ready(report()))).findings;
    expect(f).toMatchObject({
      id: "f1",
      rule: { id: "power.ldo-dropout", name: "power.ldo-dropout", version: "1.0.0" },
      pack: { id: "power", name: "power" },
      severity: "error",
      state: "fail",
      blocksGate: true,
      waivable: true,
      measure: { unit: "V", value: 0.3, limit: 0.45, margin: -0.15 },
    });
  });

  it("闸门：fail、insufficient 都是不能定稿，pass 才放行；四组成员原样搬过来，闸门行核对得上", () => {
    expect(
      readyReport(resultView(ready(report({ gate: { ...report().gate, verdict: "pass" } })))).gate.verdict,
    ).toBe("pass");
    for (const verdict of ["fail", "insufficient"] as const) {
      const view = readyReport(resultView(ready(report({ gate: { ...report().gate, verdict } }))));
      expect(view.gate).toEqual({
        verdict: "blocked",
        unwaivedFailures: ["f1"],
        gatingInsufficient: [],
        coverageGaps: [{ pack: "assembly", rule: "assembly.enclosure-3d" }],
        requiredPacksDisabled: ["emc"],
      });
      expect(gateLine(view).problem).toBeNull();
    }
  });

  it("两页同名的对象是两个引用，按适配器、页或层、对象 ID 区分；缺页或层的没有所在位置，只出对象卡片", () => {
    const [f] = readyReport(resultView(ready(report()))).findings;
    expect(f?.objects.map((o) => [o.key, o.label, o.place])).toEqual([
      ["jlc:sch-1:u2", "U2", "sch-1"],
      ["jlc:top:pcb-u2", "U2", "top"],
      ["jlc:?:d2", "D2", null],
    ]);
  });

  it("规则出处和事实出处分开原样带过来，不合并、不丢", () => {
    const rule = {
      kind: "standard",
      document: "GB 4943.1-2022",
      revision: "2022",
      locator: "表 G.12",
    } as const;
    const fact = { kind: "datasheet", document: "AMS1117 手册", revision: "Rev 1.3", page: 3 } as const;
    const cited = finding({ id: "f5", state: "fail", ruleSources: [rule], factSources: [fact] });
    const [f] = readyReport(resultView(ready(report({ findings: [cited] })))).findings;
    expect(f?.sources).toEqual({ rule: [rule], fact: [fact] });
  });

  it("测量缺项就缺项，不补 0；没有测量就没有 measure", () => {
    const only: Finding = finding({ id: "f3", state: "insufficient", measurement: { unit: "V", limit: 3 } });
    const none = finding({ id: "f4", state: "pass" });
    const [a, b] = readyReport(resultView(ready(report({ findings: [only, none] })))).findings;
    expect(a?.measure).toEqual({ unit: "V", limit: 3 });
    expect(b && "measure" in b).toBe(false);
  });

  it("覆盖按包、规则、整份报告三种范围对上键；整份报告用占位包 ID", () => {
    const rows: Coverage[] = [
      { ref: { scope: "report" }, required: true, status: "blind", reason: "没有启用的包" },
      ...report().coverage,
    ];
    const view = readyReport(
      resultView(
        ready(
          report({
            coverage: rows,
            gate: { ...report().gate, coverageGaps: [{ scope: "report" }] },
          }),
        ),
      ),
    );
    expect(view.coverage.map((c) => [c.pack.id, c.pack.name, c.rule?.id, c.status, c.required])).toEqual([
      [REPORT_SCOPE, "整份报告", undefined, "blind", true],
      ["power", "power", undefined, "full", true],
      ["assembly", "assembly", "assembly.enclosure-3d", "blind", true],
      ["emc", "emc", undefined, "disabled", true],
    ]);
    expect(view.gate.coverageGaps).toEqual([{ pack: REPORT_SCOPE }]);
  });

  it("当前和历史：历史带球权 epoch 和交出时刻", () => {
    const current = readyReport(resultView(ready(report({ standing: { kind: "current", epoch: 2 } }))));
    expect(current.standing).toEqual({ kind: "current" });
    const historical = readyReport(
      resultView(
        ready(report({ standing: { kind: "historical", epoch: 3, releasedAt: "2026-12-09T02:20:00Z" } })),
      ),
    );
    expect(historical.standing).toEqual({ kind: "historical", epoch: 3, since: "2026-12-09T02:20:00Z" });
  });
});

describe("基线", () => {
  it("协议的五个值原样带到发现上", () => {
    const states = ["new", "unchanged", "worsened", "absent", "improved"] as const;
    const findings = states.map((baselineState, i) => finding({ id: `b${i}`, state: "fail", baselineState }));
    const view = readyReport(resultView(ready(report({ findings }))));
    expect(view.findings.map((f) => f.baseline)).toEqual([...states]);
  });

  it("整份报告没有基线时发现没有基线字段，不编造「未变」", () => {
    const [f] = readyReport(resultView(ready(report()))).findings;
    expect(f && "baseline" in f).toBe(false);
  });
});

describe("报告不可用", () => {
  it("核心说哪一步不可用就是哪一步，原话原样带上", () => {
    const reasons = [
      "computing",
      "awaitingSnapshot",
      "releasing",
      "reclaiming",
      "noProject",
      "coreError",
    ] as const;
    for (const reason of reasons)
      expect(resultView({ status: "unavailable", reason })).toEqual({ kind: "unavailable", reason });
    expect(resultView({ status: "unavailable", reason: "coreError", message: "包加载失败" })).toEqual({
      kind: "unavailable",
      reason: "coreError",
      message: "包加载失败",
    });
  });

  it("工程查询回 null 是没有工程，不是出错", () => {
    expect(NO_PROJECT).toEqual({ kind: "unavailable", reason: "noProject" });
  });
});

describe("请求失败", () => {
  it("-32601 是核心没接通这项功能", () => {
    expect(failureView({ reason: "桌面不支持", code: RpcErrorCode.METHOD_NOT_FOUND })).toEqual({
      kind: "error",
      cause: "notWired",
      detail: "桌面不支持",
    });
  });

  it("别的错误码是核心拒绝了，原因里带上码", () => {
    expect(failureView({ reason: "响应超过上限", code: RpcErrorCode.EXECUTION_FAILED })).toEqual({
      kind: "error",
      cause: "failed",
      detail: "响应超过上限（1004）",
    });
  });

  it("没有错误码是连不上核心", () => {
    expect(failureView({ reason: "没有指定核心" })).toEqual({
      kind: "error",
      cause: "connection",
      detail: "没有指定核心",
    });
  });
});
