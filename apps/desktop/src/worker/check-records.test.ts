import path from "node:path";
import type { HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it, vi } from "vitest";
import type { BoardEvidence, CheckDetail } from "../shared/agent-protocol";
import { CheckRecords, parseCheck, readsCopy, verdictOf } from "./check-records";

const RUN = "nexteda://run/mfg-check/1790000000000-abcdef12/";
const REVIEW = "nexteda_review_schematic__schreview_run";
const MFG = "nexteda_mfg_check__mfg_cross_check";
const finding = (severity: string, extra: object = {}) => ({
  ruleId: "R001",
  severity,
  title: `${severity} 问题`,
  observation: "看到的",
  suggestion: "这样改",
  location: { designators: ["R1"], nets: ["SDA"] },
  ...extra,
});

const done = (uri = `${RUN}report.md`, extra: Partial<HostToolResult> = {}): HostToolResult => ({
  isError: false,
  text: "{}",
  resourceLinks: [{ uri }],
  ...extra,
});

function setup(files: Record<string, unknown>, recordFails = false) {
  const saved: Record<string, unknown>[] = [];
  const published: CheckDetail[][] = [];
  const failed = vi.fn();
  const recorded = vi.fn();
  const reads: string[] = [];
  const records = new CheckRecords(
    {
      callTool: async (_name, args) => {
        saved.push(args);
        return { isError: recordFails, text: recordFails ? "写不进去" : "{}" };
      },
      readResourceContents: async (uri) => {
        reads.push(uri);
        if (!(uri in files)) throw new Error("找不到");
        return { text: JSON.stringify(files[uri]) };
      },
    },
    { projectDir: path.resolve("/proj"), publish: (c) => published.push(c), recorded, failed },
  );
  return { records, saved, published, failed, recorded, reads };
}

const evidence = (id: number, reference: string, extra: Partial<BoardEvidence> = {}): BoardEvidence => ({
  id,
  subject: "生产文件核对",
  verdict: "fail",
  source: "tool",
  reference,
  stale: false,
  staleReasons: [],
  ...extra,
});

describe("读插件的结果文件", () => {
  it("没通过的排在提醒前面，位号和网络带上", () => {
    const p = parseCheck("mfg", { findings: [finding("P2"), finding("P0")] });
    expect(p.findings.map((f) => f.severity)).toEqual(["fail", "warn"]);
    expect(p.findings[0]).toMatchObject({ refs: ["R1"], nets: ["SDA"], fix: "这样改", byModel: false });
    expect(verdictOf(p)).toBe("fail");
  });

  it("评审跳过的原因说成话", () => {
    const p = parseCheck("review", {
      findings: [],
      coverage: { skippedRules: [{ ruleId: "R005", reason: "drc unavailable" }] },
      openQuestions: [{ question: "J1.A8 悬空，请确认。" }],
    });
    expect(p.unchecked).toEqual(["没给嘉立创的 DRC 结果", "J1.A8 悬空，请确认。"]);
  });

  it("P1 也算没通过", () => {
    expect(verdictOf(parseCheck("mfg", { findings: [finding("P1")] }))).toBe("fail");
  });

  it("跳过的和没判定的不能算通过", () => {
    const p = parseCheck("mfg", {
      findings: [],
      skippedChecks: [{ checkId: "MFG-003", reason: "没给坐标文件" }],
    });
    expect(p.unchecked).toEqual(["MFG-003：没给坐标文件"]);
    expect(verdictOf(p)).toBe("insufficient");
    expect(verdictOf(parseCheck("sim", { verdict: "unverified" }))).toBe("insufficient");
    expect(verdictOf(parseCheck("review", { findings: [] }))).toBe("pass");
  });

  it("仿真不通过时至少有一条", () => {
    expect(verdictOf(parseCheck("sim", { verdict: "fail" }))).toBe("fail");
    const p = parseCheck("sim", {
      verdict: "fail",
      thresholdChecks: { vout_ripple: "fail", pm: "pass" },
    });
    expect(p.findings.map((f) => f.title)).toEqual(["vout_ripple 超出阈值"]);
  });

  it("看不懂的文件不当成没问题", () => {
    expect(() => parseCheck("review", { oops: 1 })).toThrow("看不懂");
  });

  it("认得出读的是工作副本", () => {
    const dir = path.resolve("/proj");
    expect(readsCopy({ netlist: ".nexteda/workcopy/r1/a.net" }, dir)).toBe(true);
    expect(readsCopy({ netlist: "a.net", top: 5 }, dir)).toBe(false);
  });
});

describe("记录和读回", () => {
  it("检查返回后记一条，指向结果文件", async () => {
    const t = setup({ [`${RUN}diff.json`]: { findings: [finding("P0")] } });
    await t.records.observe(MFG, {}, done());
    expect(t.saved).toEqual([
      {
        subject: "生产文件核对",
        verdict: "fail",
        source: "tool",
        reference: `${RUN}diff.json#check=mfg`,
      },
    ]);
    expect(t.recorded).toHaveBeenCalledOnce();
  });

  it("模型参与判断的不记成通过", async () => {
    const t = setup({ [`${RUN}findings.final.json`]: { mode: "standard", findings: [] } });
    await t.records.observe(REVIEW, {}, done());
    expect(t.saved[0]).toMatchObject({ source: "inference", verdict: "insufficient" });
  });

  it("模型还没复核完的不记", async () => {
    const t = setup({ [`${RUN}findings.final.json`]: { findings: [] } });
    await t.records.observe(REVIEW, {}, done(undefined, { structuredContent: { status: "awaiting_ai" } }));
    expect(t.saved).toEqual([]);
  });

  it("失败的调用和别的工具不记", async () => {
    const t = setup({});
    await t.records.observe(MFG, {}, done(undefined, { isError: true }));
    await t.records.observe("workspace_status", {}, done());
    expect(t.saved).toEqual([]);
    expect(t.failed).not.toHaveBeenCalled();
  });

  it("读不到结果或宿主拒收，报出原因", async () => {
    const lost = setup({});
    await lost.records.observe(MFG, {}, done());
    expect(lost.failed).toHaveBeenCalledWith("mfg", "找不到");
    const refused = setup({ [`${RUN}diff.json`]: { findings: [] } }, true);
    await refused.records.observe(MFG, {}, done());
    expect(refused.failed).toHaveBeenCalledWith("mfg", "写不进去");
    expect(refused.recorded).not.toHaveBeenCalled();
  });

  it("重开后每项取最新的一条，带过期标记；没变化不重发", async () => {
    const t = setup({ [`${RUN}diff.json`]: { findings: [finding("P0")] } });
    const list = [
      evidence(1, "nexteda://run/mfg-check/1780000000000-00000000/diff.json#check=mfg"),
      evidence(2, `${RUN}diff.json#check=mfg&copy`, { stale: true }),
      evidence(3, "模型记的结论"),
    ];
    await t.records.update(list);
    await t.records.update(list);
    expect(t.published).toHaveLength(1);
    expect(t.published[0]).toMatchObject([{ id: "mfg", stale: true, copy: true, at: 1790000000000 }]);
    expect(t.reads).toEqual([`${RUN}diff.json`]);
  });

  it("结果文件没了照实说，下次再试", async () => {
    const files: Record<string, unknown> = {};
    const t = setup(files);
    const list = [evidence(1, `${RUN}diff.json#check=mfg`)];
    await t.records.update(list);
    expect(t.records.latest()).toMatchObject([{ missing: "找不到", findings: [] }]);
    files[`${RUN}diff.json`] = { findings: [] };
    await t.records.update(list);
    expect(t.records.latest()?.[0]?.missing).toBeUndefined();
  });

  it("包住的连接原样返回结果", async () => {
    const result = done();
    const host = { callTool: async () => result, other: () => 7 };
    const wrapped = setup({}).records.wrap(host as never) as typeof host;
    await expect(wrapped.callTool()).resolves.toBe(result);
    expect(wrapped.other()).toBe(7);
  });
});
