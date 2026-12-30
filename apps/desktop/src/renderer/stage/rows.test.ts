import { describe, expect, it } from "vitest";
import type { BoardEvidence, CheckRun } from "../../shared/agent-protocol";
import { bomRows, checkRows, requirementSummary, worstMark } from "./rows";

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
    const board = (...evidence: BoardEvidence[]) => ({ evidence, requirements: [], logProblems: [] });
    expect(worstMark(null, [])).toBeNull();
    expect(worstMark(board(stale), [])).toBe("none");
    expect(worstMark(board(stale), [run({ outcome: "issues" })])).toBe("fail");
    expect(worstMark(board(stale, fail), [])).toBe("fail");
    expect(worstMark(board(), [run({ outcome: "issues", outdated: true })])).toBe("none");
    // 已经代替、作废的不算现在的状态
    expect(worstMark(board({ ...stale, archived: "#2 took its place" }), [])).toBeNull();
    const requirement = { number: "R-1", title: "", evidenceIds: [], state: "failed" as const };
    expect(worstMark({ ...board(), requirements: [requirement] }, [])).toBe("fail");
    expect(worstMark({ ...board(), requirements: [{ ...requirement, state: "open" }] }, [])).toBeNull();
    const changed = "line 1 not counted: not written by NextEDA, or changed since";
    expect(worstMark({ ...board(), logProblems: [changed] }, [])).toBe("fail");
    const newer = "line 1 not counted: written by a newer NextEDA; update NextEDA to use it";
    expect(worstMark({ ...board(), logProblems: [newer] }, [])).toBeNull();
  });

  it("需求一行说清几条满足、几条不满足、几条还没查清", () => {
    const of = (...states: ("passed" | "failed" | "outdated" | "unchecked")[]) =>
      requirementSummary(states.map((state) => ({ number: "", title: "", state, evidenceIds: [] })));
    expect(of("passed", "failed", "outdated", "unchecked")).toBe("1 条满足，1 条不满足，2 条还没查清");
    expect(of("passed", "passed")).toBe("2 条满足");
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
