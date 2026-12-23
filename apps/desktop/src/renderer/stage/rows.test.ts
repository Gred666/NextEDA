import { describe, expect, it } from "vitest";
import type { BoardEvidence, CheckDetail, CheckFinding, CheckRun } from "../../shared/agent-protocol";
import { bomRows, checkRows, worstMark } from "./rows";

const run = (over: Partial<CheckRun>): CheckRun => ({
  id: "drc",
  at: 1,
  outcome: "clean",
  outdated: false,
  ...over,
});

describe("检查清单", () => {
  it("没跑过的写「没跑」，一项不少", () => {
    const rows = checkRows([]);
    expect(rows).toHaveLength(6);
    expect(rows.every((r) => r.result === "没跑" && r.mark === "none")).toBe(true);
  });

  it("跑过的说结果；改过图之后不再读成通过", () => {
    const drc = (r: CheckRun) => checkRows([r]).find((x) => x.id === "drc");
    expect(drc(run({}))).toMatchObject({ mark: "pass", result: "没有发现问题" });
    expect(drc(run({ outcome: "issues", count: 3 }))).toMatchObject({
      mark: "fail",
      result: "3 处问题，详情在对话里",
    });
    expect(drc(run({ outcome: "failed" }))).toMatchObject({ mark: "none", result: "没跑成" });
    expect(drc(run({ outdated: true }))).toMatchObject({ mark: "none" });
    expect(drc(run({ outdated: true }))?.result).toContain("要重跑");
  });

  it("页签上的记号：有问题优先，其次旧了", () => {
    const stale = { stale: true, verdict: "pass" } as BoardEvidence;
    const fail = { stale: false, verdict: "fail" } as BoardEvidence;
    expect(worstMark([], [])).toBeNull();
    expect(worstMark([stale], [])).toBe("none");
    expect(worstMark([stale], [run({ outcome: "issues" })])).toBe("fail");
    expect(worstMark([fail], [])).toBe("fail");
    expect(worstMark([], [run({ outcome: "issues", outdated: true })])).toBe("none");
  });
});

describe("物料清单", () => {
  const drawn = [
    { ref: "R10", value: "4.7k" },
    { ref: "R2", value: "4.7k" },
    { ref: "U1", value: "STM32" },
    { ref: "H1" },
    { ref: "H2" },
  ];

  it("值和料号一样的并一行，位号按数字排；什么都不知道的不并", () => {
    const rows = bomRows(drawn, { R2: { supplierPart: "C1" }, R10: { supplierPart: "C1" } });
    expect(rows.map((r) => r.refs)).toEqual([["H1"], ["H2"], ["R2", "R10"], ["U1"]]);
    expect(rows[2]).toMatchObject({ value: "4.7k", supplierPart: "C1", changed: false });
  });

  it("读到了没有料号和根本没读到不并在一起", () => {
    const rows = bomRows(drawn, { R2: {} });
    expect(rows.filter((r) => r.value === "4.7k").map((r) => r.read)).toEqual([true, false]);
  });

  it("料号不同就分行", () => {
    const rows = bomRows(drawn, { R2: { supplierPart: "C1" }, R10: { supplierPart: "C2" } });
    expect(rows.filter((r) => r.value === "4.7k")).toHaveLength(2);
  });

  it("读到过、图上没有的也列；改过又不在图上的不列；没有图时只有读到的", () => {
    expect(bomRows(drawn, { J9: { supplierPart: "C9" } }).some((r) => r.refs.includes("J9"))).toBe(true);
    expect(bomRows(drawn, { J9: { changed: true } }).some((r) => r.refs.includes("J9"))).toBe(false);
    expect(bomRows([], { J9: { changed: true } })).toEqual([
      {
        refs: ["J9"],
        value: undefined,
        model: undefined,
        supplierPart: undefined,
        changed: true,
        read: true,
      },
    ]);
  });
});

describe("有逐条结果时的一行", () => {
  const detail: CheckDetail = {
    id: "mfg",
    at: 100,
    stale: false,
    copy: false,
    verdict: "pass",
    findings: [],
    unchecked: [],
    byModel: false,
  };
  const row = (d: Partial<CheckDetail>, runs: CheckRun[] = []) =>
    checkRows(runs, [{ ...detail, ...d }]).find((r) => r.id === "mfg");
  const bad: CheckFinding = {
    severity: "fail",
    title: "",
    detail: "",
    fix: "",
    refs: [],
    nets: [],
    byModel: false,
  };

  it("只有全查过、没问题、不是模型判的才算通过", () => {
    expect(row({})).toMatchObject({ mark: "pass", result: "没有发现问题" });
    expect(row({ unchecked: ["a"] })).toMatchObject({ mark: "none", result: "1 项没查" });
    expect(row({ byModel: true })).toMatchObject({ mark: "none", result: "模型没发现问题" });
    expect(row({ stale: true })?.mark).toBe("none");
    expect(row({ missing: "没了" })).toMatchObject({ mark: "none", result: "明细读不到" });
  });

  it("没通过和提醒分开数", () => {
    expect(row({ findings: [bad, { ...bad, severity: "warn" }] })).toMatchObject({
      mark: "fail",
      result: "1 处没通过 · 1 条提醒",
    });
  });

  it("改过图或之后没跑成，不沿用旧结论", () => {
    const run: CheckRun = { id: "mfg", at: 200, outcome: "failed", outdated: false };
    expect(row({}, [run])).toMatchObject({ mark: "none" });
    expect(row({}, [run])?.result).toContain("这次没跑成");
    expect(row({}, [{ ...run, outcome: "clean", outdated: true }])?.mark).toBe("none");
    // 比这份结果早的失败不算数
    expect(row({}, [{ ...run, at: 50 }])).toMatchObject({ mark: "pass" });
  });
});
