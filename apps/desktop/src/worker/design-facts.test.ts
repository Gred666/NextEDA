import type { HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import { CHECK_DESIGN_TOOL, DesignFacts, READ_BOARD_TOOL, SELECTION_TOOL } from "./design-facts";
import { APPLY_TOOL } from "./diff-card";

const ok = (payload: unknown): HostToolResult => ({ isError: false, text: JSON.stringify(payload) });
const failed: HostToolResult = { isError: true, text: "boom" };
type Facts = Extract<ServerMessage, { type: "facts" }>;

function setup() {
  const sent: Facts[] = [];
  const facts = new DesignFacts(
    (m) => sent.push(m),
    () => 100,
  );
  return { facts, sent, last: () => sent.at(-1) as Facts };
}
const checked = (erc: unknown[], violations: unknown[]) => ok({ checks: { erc, drc: { violations } } });
const BOARD = ok({
  snapshot: {
    parts: {
      R7: { supplier_part: "C23162", supplier: "LCSC", subPart: "0603WAF4701T5E.1", id: "a" },
      C9: { supplier_part: null, supplier: null, subPart: null },
    },
  },
});

describe("检查跑过没有", () => {
  it("什么都没跑过就什么都不发", () => {
    const { facts, sent } = setup();
    facts.observe("workspace_status", ok({}));
    expect(sent).toEqual([]);
    expect(facts.latest()).toBeUndefined();
  });

  it("规则检查分原理图和 PCB 两项；PCB 报得出几处", () => {
    const { facts, last } = setup();
    facts.observe(CHECK_DESIGN_TOOL, checked([], [{}, {}]));
    expect(last().checks).toEqual([
      { id: "erc", outcome: "clean", at: 100, outdated: false },
      { id: "drc", outcome: "issues", count: 2, at: 100, outdated: false },
    ]);
    facts.observe(CHECK_DESIGN_TOOL, checked([{}], []));
    expect(last().checks.map((c) => c.outcome)).toEqual(["issues", "clean"]);
    facts.observe(CHECK_DESIGN_TOOL, failed);
    expect(last().checks.map((c) => c.outcome)).toEqual(["failed", "failed"]);
  });

  it("别的检查只说跑没跑成", () => {
    const { facts, last } = setup();
    facts.observe("nexteda_mfg_check__mfg_cross_check", ok({ anything: 1 }));
    facts.observe("nexteda_sim_ngspice__ngspice_run", failed);
    expect(last().checks.map((c) => [c.id, c.outcome])).toEqual([
      ["mfg", "done"],
      ["sim", "failed"],
    ]);
  });

  it("改过图之后旧结果标「改过图」，改图失败不标", () => {
    const { facts, sent, last } = setup();
    facts.observe(CHECK_DESIGN_TOOL, checked([], []));
    facts.observe(APPLY_TOOL, failed);
    expect(sent).toHaveLength(1);
    facts.observe(APPLY_TOOL, ok({ semanticDiff: {} }));
    expect(last().checks.every((c) => c.outdated)).toBe(true);
    facts.observe(CHECK_DESIGN_TOOL, checked([], []));
    expect(last().checks.some((c) => c.outdated)).toBe(false);
  });

  it("改图结果不明（副本里可能已有一部分改动）也标「改过图」，不能再读成通过", () => {
    const { facts, last } = setup();
    facts.observe(CHECK_DESIGN_TOOL, checked([], []));
    const unknown = JSON.stringify({ status: "unknown_outcome", doNotReplay: true });
    facts.observe(APPLY_TOOL, { isError: true, text: unknown });
    expect(last().checks.every((c) => c.outdated)).toBe(true);
  });
});

describe("器件料号", () => {
  it("读原理图的快照里取料号和型号；换料、删器件跟着改", () => {
    const { facts, last } = setup();
    facts.observe(READ_BOARD_TOOL, BOARD);
    expect(last().parts).toEqual({
      R7: { supplierPart: "C23162", supplier: "LCSC", model: "0603WAF4701T5E" },
      C9: {},
    });
    facts.observe(
      APPLY_TOOL,
      ok({
        semanticDiff: {
          partsRemoved: ["C9", "X1"],
          partsModified: [
            { id: "R7", changes: [{ field: "supplier_part", before: "C23162", after: "C25804" }] },
          ],
        },
      }),
    );
    expect(last().parts).toEqual({ R7: { changed: true }, C9: { changed: true } });
    expect(facts.latest()?.parts).toEqual(last().parts);
    // 重新读一次就换成读到的
    facts.observe(READ_BOARD_TOOL, BOARD);
    expect(last().parts.R7?.supplierPart).toBe("C23162");
  });

  it("只挪了位置的器件料号还作数", () => {
    const { facts, last } = setup();
    facts.observe(READ_BOARD_TOOL, BOARD);
    facts.observe(
      APPLY_TOOL,
      ok({ semanticDiff: { partsModified: [{ id: "R7", changes: [{ field: "x", before: 1, after: 2 }] }] } }),
    );
    expect(last().parts.R7?.supplierPart).toBe("C23162");
  });

  it("读几何文件的结果没有快照，不清掉已经读到的", () => {
    const { facts, sent } = setup();
    facts.observe(READ_BOARD_TOOL, BOARD);
    facts.observe(READ_BOARD_TOOL, ok({ pcbGeometry: "x.json" }));
    expect(sent).toHaveLength(1);
  });
});

describe("选型检查", () => {
  const report = {
    lcsc: "C2909890",
    role: "温湿度传感器",
    status: "unverified",
    gates: [
      { gate: "identity", status: "pass", reasons: [] },
      { gate: "supply", status: "unverified", reasons: ["没有这个料号的库存查询结果"] },
      { gate: "坏的", status: "maybe", reasons: [] },
    ],
    comparison: { gate: "comparison", status: "fail", reasons: ["没比过"] },
  };

  it("按料号记最近一次：五关和比较都带原因，读不出状态的那条不记", () => {
    const { facts, last } = setup();
    facts.observe(SELECTION_TOOL, ok(report));
    expect(last().selections.C2909890).toEqual({
      role: "温湿度传感器",
      gates: [
        { gate: "identity", status: "pass", reasons: [] },
        { gate: "supply", status: "unverified", reasons: ["没有这个料号的库存查询结果"] },
        { gate: "comparison", status: "fail", reasons: ["没比过"] },
      ],
    });
    facts.observe(SELECTION_TOOL, ok({ ...report, comparison: undefined, gates: report.gates.slice(0, 1) }));
    expect(last().selections.C2909890?.gates).toHaveLength(1);
  });

  it("出错、没有料号、一关都读不出：什么也不记", () => {
    const { facts, sent } = setup();
    facts.observe(SELECTION_TOOL, { ...ok(report), isError: true });
    facts.observe(SELECTION_TOOL, ok({ ...report, lcsc: "" }));
    facts.observe(SELECTION_TOOL, ok({ lcsc: "C1", gates: [{ gate: "x" }] }));
    expect(sent).toEqual([]);
  });
});
