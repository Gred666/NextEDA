import { describe, expect, it } from "vitest";
import { checkTree, coverageGroups, findingActions, gateLine, notice } from "./derive";
import { BLOCKED, FINDINGS, PASSED } from "./fixtures";
import type { FindingView, ReportView, UnavailableReason } from "./model";

const byId = (id: string): FindingView => {
  const f = FINDINGS.find((x) => x.id === id);
  if (!f) throw new Error(id);
  return f;
};

describe("闸门行", () => {
  it("四类分开计数，计数等于成员数，成员能点开", () => {
    const line = gateLine(BLOCKED);
    expect(line).toMatchObject({ pass: false, problem: null });
    expect(line.items.map((i) => i.text)).toEqual([
      "2 项失败未豁免",
      "1 项缺数据（阻断或错误级）",
      "1 项没覆盖",
      "1 个该开的包被关了",
    ]);
    expect(line.items[0]?.findings.map((f) => f.id)).toEqual(["f-ldo-dropout", "f-mains-creepage"]);
    expect(line.items[2]?.coverage[0]?.reason).toBe("嘉立创适配器不支持 3D 外壳（D43）");
    expect(line.items[3]?.coverage[0]?.pack.id).toBe("emc");
  });

  it("只有警告级缺数据时放行，没有项", () => {
    expect(gateLine(PASSED)).toEqual({ pass: true, items: [], problem: null });
  });

  it("为 0 的项不显示", () => {
    const report: ReportView = {
      ...BLOCKED,
      gate: { ...BLOCKED.gate, unwaivedFailures: [], gatingInsufficient: [], coverageGaps: [] },
    };
    expect(gateLine(report).items.map((i) => i.kind)).toEqual(["requiredPacksDisabled"]);
  });

  it("结论说放行却列了挡签核的项：按不能定稿显示并说明", () => {
    const line = gateLine({ ...BLOCKED, gate: { ...BLOCKED.gate, verdict: "pass" } });
    expect(line.pass).toBe(false);
    expect(line.problem).toContain("结论是放行，却列了挡签核的项");
  });

  it("结论说不能定稿却没列原因：说明", () => {
    expect(gateLine({ ...PASSED, gate: { ...PASSED.gate, verdict: "blocked" } }).problem).toContain(
      "没列原因",
    );
  });

  it("成员对不上报告：不认的成员不计数，说明哪条", () => {
    const line = gateLine({
      ...BLOCKED,
      gate: {
        ...BLOCKED.gate,
        unwaivedFailures: ["f-ldo-dropout", "f-ldo-thermal", "f-gone"],
        requiredPacksDisabled: ["rf"],
      },
    });
    expect(line.pass).toBe(false);
    expect(line.items[0]?.text).toBe("1 项失败未豁免");
    expect(line.problem).toContain("f-ldo-thermal 不是失败");
    expect(line.problem).toContain("报告里没有 f-gone");
    expect(line.problem).toContain("rf 不是被关掉的必需包");
  });

  it("结论说放行、成员全空，报告里却有挡签核的项：按不能定稿显示，写出漏了哪个", () => {
    const empty = {
      unwaivedFailures: [],
      gatingInsufficient: [],
      coverageGaps: [],
      requiredPacksDisabled: [],
    };
    const line = gateLine({ ...BLOCKED, gate: { verdict: "pass", ...empty } });
    expect(line.pass).toBe(false);
    expect(line.items).toEqual([]);
    expect(line.problem).toContain("f-ldo-dropout 挡签核，却没列进「失败未豁免」");
    expect(line.problem).toContain("f-mains-creepage 挡签核，却没列进「失败未豁免」");
    expect(line.problem).toContain("f-ldo-thermal 挡签核，却没列进「缺数据」");
    expect(line.problem).toContain("必需包 emc 被关了，却没列进「该开的包被关了」");
  });
});

describe("检查树", () => {
  it("按包分组，有失败的包排前，包内失败、数据不足在前", () => {
    const tree = checkTree([...FINDINGS].reverse());
    expect(tree.map((n) => n.pack.id)).toEqual(["power", "pullup"]);
    expect(tree[0]?.findings.map((f) => f.state)).toEqual(["fail", "fail", "insufficient", "pass"]);
    expect(tree[1]?.findings.map((f) => f.state)).toEqual(["insufficient", "pass", "inapplicable"]);
    expect(tree[0]?.counts).toEqual({ pass: 1, fail: 2, insufficient: 1, inapplicable: 0 });
  });
});

describe("覆盖矩阵", () => {
  it("必需包被关和可选包没开分开", () => {
    const g = coverageGroups(BLOCKED.coverage);
    expect(g.ran.map((c) => c.status)).toEqual(["full", "partial", "blind"]);
    expect(g.requiredOff.map((c) => c.pack.id)).toEqual(["emc"]);
    expect(g.optionalOff.map((c) => c.pack.id)).toEqual(["rf"]);
  });
});

describe("入口", () => {
  it("数据不足只给补数据和标为不适用，带了 waivable 也不给豁免", () => {
    const f = byId("f-ldo-thermal");
    expect(findingActions(f)).toEqual({ actions: ["supply", "notApplicable"], note: null });
    expect(findingActions({ ...f, waivable: true }).actions).not.toContain("waive");
  });

  it("失败能豁免给豁免，不能豁免写核心给的原因", () => {
    expect(findingActions(byId("f-ldo-dropout"))).toEqual({ actions: ["waive"], note: null });
    expect(findingActions(byId("f-mains-creepage"))).toEqual({
      actions: [],
      note: "市电高压阻断项不能豁免，逐项确认（D36、D39）",
    });
  });

  it("通过和不适用没有入口", () => {
    expect(findingActions(byId("f-decoupling")).actions).toEqual([]);
    expect(findingActions(byId("f-5v-tolerant")).actions).toEqual([]);
  });
});

describe("报告拿不到", () => {
  const reasons: UnavailableReason[] = [
    "computing",
    "awaitingSnapshot",
    "releasing",
    "reclaiming",
    "noProject",
    "coreError",
  ];

  it("每种不可用原因都写清哪一步、为什么、能做什么：不空白，也不说通过", () => {
    for (const reason of reasons) {
      const n = notice({ kind: "unavailable", reason });
      expect([reason, n.title, n.why, n.todo].every((t) => t.length > 0)).toBe(true);
      expect(`${n.title}${n.why}${n.todo}`).not.toMatch(/通过|可以定稿/);
    }
  });

  it("计算中、等快照、交出中、交回后重算是进行中；没有工程、核验出错是失败", () => {
    expect(reasons.map((reason) => notice({ kind: "unavailable", reason }).tone)).toEqual([
      "progress",
      "progress",
      "progress",
      "progress",
      "fail",
      "fail",
    ]);
  });

  it("没有工程说「还没有工程」，没有工程不是核验失败", () => {
    expect(notice({ kind: "unavailable", reason: "noProject" }).title).toBe("还没有工程，没法核验");
  });

  it("核心给的原话原样带上，没给就不带", () => {
    expect(notice({ kind: "unavailable", reason: "coreError", message: "包 power 加载失败" }).detail).toBe(
      "包 power 加载失败",
    );
    expect("detail" in notice({ kind: "unavailable", reason: "coreError" })).toBe(false);
  });

  it("功能未接入、连不上、核心拒绝各是各的说法，都是失败，都带原话", () => {
    const views = (["notWired", "connection", "failed"] as const).map((cause) =>
      notice({ kind: "error", cause, detail: "原话" }),
    );
    expect(new Set(views.map((n) => n.title)).size).toBe(3);
    expect(views.map((n) => [n.tone, n.detail])).toEqual([
      ["fail", "原话"],
      ["fail", "原话"],
      ["fail", "原话"],
    ]);
  });
});
