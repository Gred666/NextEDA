import { describe, expect, it } from "vitest";
import type { BoardEvidence } from "../../shared/agent-protocol";
import { about, bomRows, requirementSummary, worstMark } from "./rows";

describe("检查清单", () => {
  it("页签上的记号：有问题优先，其次旧了", () => {
    const stale = { stale: true, verdict: "pass" } as BoardEvidence;
    const fail = { stale: false, verdict: "fail" } as BoardEvidence;
    const board = (...evidence: BoardEvidence[]) => ({ evidence, requirements: [], logProblems: [] });
    expect(worstMark(null)).toBeNull();
    expect(worstMark(board(stale))).toBe("none");
    expect(worstMark(board(stale, fail))).toBe("fail");
    // 已经代替、作废的不算现在的状态
    expect(worstMark(board({ ...stale, archived: "#2 took its place" }))).toBeNull();
    const requirement = { number: "R-1", title: "", evidenceIds: [], state: "failed" as const };
    expect(worstMark({ ...board(), requirements: [requirement] })).toBe("fail");
    expect(worstMark({ ...board(), requirements: [{ ...requirement, state: "open" }] })).toBeNull();
    const changed = "line 1 not counted: not written by NextEDA, or changed since";
    expect(worstMark({ ...board(), logProblems: [changed] })).toBe("fail");
    const newer = "line 1 not counted: written by a newer NextEDA; update NextEDA to use it";
    expect(worstMark({ ...board(), logProblems: [newer] })).toBeNull();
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
    expect(rows[2]).toMatchObject({ value: "4.7k", supplierPart: "C1" });
  });

  it("读到了没有料号和根本没读到不并在一起", () => {
    const rows = bomRows(drawn, { R2: {} });
    expect(rows.filter((r) => r.value === "4.7k").map((r) => r.read)).toEqual([true, false]);
  });

  it("料号不同就分行", () => {
    const rows = bomRows(drawn, { R2: { supplierPart: "C1" }, R10: { supplierPart: "C2" } });
    expect(rows.filter((r) => r.value === "4.7k")).toHaveLength(2);
  });

  it("读到过、图上没有的也列；没有图时只有读到的，图上没写值就用读到的", () => {
    expect(bomRows(drawn, { J9: { supplierPart: "C9" } }).some((r) => r.refs.includes("J9"))).toBe(true);
    expect(bomRows(drawn, { H1: { value: "M3" }, R2: { value: "5k" } }).map((r) => r.value)).toEqual([
      "M3",
      undefined,
      "4.7k",
      "4.7k",
      "STM32",
    ]);
    expect(bomRows([], { J9: {} })).toEqual([
      { refs: ["J9"], value: undefined, model: undefined, supplierPart: undefined, read: true },
    ]);
  });

  it("点开一行：依赖里写明了它的、标题提到它的结论；别的件和作废的不算", () => {
    const e = (subject: string, over: Partial<BoardEvidence> = {}) => ({ subject, ...over }) as BoardEvidence;
    const all = [
      e("供电", { dependsOn: ["req:R-1", "part:R2"] }),
      e("R10 功耗够不够"),
      e("R1 功耗"),
      e("R2 旧的", { archived: "#1 took its place" }),
      e("别的", { dependsOn: ["part:R21"] }),
    ];
    expect(about(all, ["R2", "R10"]).map((x) => x.subject)).toEqual(["供电", "R10 功耗够不够"]);
    expect(about(all, [])).toEqual([]);
  });
});
