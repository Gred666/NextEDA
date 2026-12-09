// 从视图模型派生面板要显示的东西。都是纯函数：只分组、排序、核对，不替核心下结论。
import type {
  CoverageView,
  ErrorCause,
  FindingState,
  FindingView,
  PanelView,
  ReportView,
  UnavailableReason,
} from "./model";

export type GateItemKind =
  | "unwaivedFailures"
  | "gatingInsufficient"
  | "coverageGaps"
  | "requiredPacksDisabled";

export interface GateItem {
  kind: GateItemKind;
  text: string;
  /** 点开后列出的成员 */
  findings: FindingView[];
  coverage: CoverageView[];
}

export interface GateLine {
  pass: boolean;
  /** 为 0 的项不在里面 */
  items: GateItem[];
  /** 核心给的结论和成员对不上时的说明；这时一律按不能定稿显示 */
  problem: string | null;
}

const sameKey = (c: CoverageView, pack: string, rule?: string): boolean =>
  c.pack.id === pack && c.rule?.id === rule;

/** 闸门行：按核心给的成员列出四类，并核对结论、成员和报告里的条目对得上 */
export function gateLine(report: ReportView): GateLine {
  const { gate } = report;
  const byId = new Map(report.findings.map((f) => [f.id, f]));
  const problems: string[] = [];

  const pick = (ids: string[], want: FindingState): FindingView[] =>
    ids.flatMap((id) => {
      const f = byId.get(id);
      if (f?.state === want) return [f];
      problems.push(f ? `${id} 不是${want === "fail" ? "失败" : "数据不足"}` : `报告里没有 ${id}`);
      return [];
    });
  const gaps = gate.coverageGaps.flatMap(({ pack, rule }) => {
    const c = report.coverage.find((row) => sameKey(row, pack, rule));
    if (c && c.status !== "full") return [c];
    problems.push(c ? `${pack} 已覆盖` : `覆盖表里没有 ${rule ?? pack}`);
    return [];
  });
  const off = gate.requiredPacksDisabled.flatMap((pack) => {
    const c = report.coverage.find((row) => sameKey(row, pack));
    if (c?.status === "disabled" && c.required) return [c];
    problems.push(c ? `${pack} 不是被关掉的必需包` : `覆盖表里没有 ${pack}`);
    return [];
  });

  const members: Omit<GateItem, "text">[] = [
    { kind: "unwaivedFailures", findings: pick(gate.unwaivedFailures, "fail"), coverage: [] },
    { kind: "gatingInsufficient", findings: pick(gate.gatingInsufficient, "insufficient"), coverage: [] },
    { kind: "coverageGaps", findings: [], coverage: gaps },
    { kind: "requiredPacksDisabled", findings: [], coverage: off },
  ];
  const items: GateItem[] = members
    .map((item) => ({ ...item, text: GATE_TEXT[item.kind](item.findings.length + item.coverage.length) }))
    .filter((item) => item.findings.length + item.coverage.length > 0);

  // 反方向：报告里核心标了挡签核的，必须列进对应的成员；漏列时按不能定稿显示，不能因为成员空了就显示通过
  const listed = {
    fail: new Set(gate.unwaivedFailures),
    insufficient: new Set(gate.gatingInsufficient),
  };
  for (const f of report.findings) {
    if (!f.blocksGate || (f.state !== "fail" && f.state !== "insufficient")) continue;
    if (!listed[f.state].has(f.id))
      problems.push(`${f.id} 挡签核，却没列进「${f.state === "fail" ? "失败未豁免" : "缺数据"}」`);
  }
  const disabledListed = new Set(gate.requiredPacksDisabled);
  for (const c of report.coverage) {
    if (c.status === "disabled" && c.required && c.rule === undefined && !disabledListed.has(c.pack.id))
      problems.push(`必需包 ${c.pack.id} 被关了，却没列进「该开的包被关了」`);
  }

  if (gate.verdict === "pass" && items.length > 0) problems.push("结论是放行，却列了挡签核的项");
  if (gate.verdict === "blocked" && items.length === 0 && problems.length === 0)
    problems.push("结论是不能定稿，却没列原因");
  const problem = problems.length > 0 ? `核心给的闸门结论和明细对不上：${problems.join("；")}` : null;
  return { pass: gate.verdict === "pass" && problem === null, items, problem };
}

const GATE_TEXT: Record<GateItemKind, (n: number) => string> = {
  unwaivedFailures: (n) => `${n} 项失败未豁免`,
  gatingInsufficient: (n) => `${n} 项缺数据（阻断或错误级）`,
  coverageGaps: (n) => `${n} 项没覆盖`,
  requiredPacksDisabled: (n) => `${n} 个该开的包被关了`,
};

const STATE_ORDER: Record<FindingState, number> = { fail: 0, insufficient: 1, pass: 2, inapplicable: 3 };

export interface PackNode {
  pack: FindingView["pack"];
  /** 失败、数据不足排前 */
  findings: FindingView[];
  counts: Record<FindingState, number>;
}

/** 检查树：按包分组；有失败的包排前，其次有数据不足的，同档按报告里的先后 */
export function checkTree(findings: FindingView[]): PackNode[] {
  const nodes = new Map<string, PackNode>();
  for (const f of findings) {
    const node = nodes.get(f.pack.id) ?? {
      pack: f.pack,
      findings: [],
      counts: { pass: 0, fail: 0, insufficient: 0, inapplicable: 0 },
    };
    node.findings.push(f);
    node.counts[f.state] += 1;
    nodes.set(f.pack.id, node);
  }
  const worst = (n: PackNode): number => Math.min(...n.findings.map((f) => STATE_ORDER[f.state]));
  return [...nodes.values()]
    .map((n) => ({
      ...n,
      findings: n.findings.toSorted((a, b) => STATE_ORDER[a.state] - STATE_ORDER[b.state]),
    }))
    .sort((a, b) => worst(a) - worst(b));
}

export interface CoverageGroups {
  /** 跑了的：已覆盖、部分覆盖、没覆盖 */
  ran: CoverageView[];
  /** 该开的包被关了：挡签核，出路是重新打开 */
  requiredOff: CoverageView[];
  /** 可选包没开：不挡 */
  optionalOff: CoverageView[];
}

export function coverageGroups(coverage: CoverageView[]): CoverageGroups {
  const off = coverage.filter((c) => c.status === "disabled");
  return {
    ran: coverage.filter((c) => c.status !== "disabled"),
    requiredOff: off.filter((c) => c.required),
    optionalOff: off.filter((c) => !c.required),
  };
}

export type FindingAction = "supply" | "notApplicable" | "waive";

/**
 * 一条发现给哪些入口（docs/桌面端M1交互.md 第三节）：数据不足只能补数据或标为不适用，
 * 失败且核心说能豁免才给豁免。数据不足即使带了 waivable 也不给豁免（D51）。
 */
export function findingActions(f: FindingView): { actions: FindingAction[]; note: string | null } {
  if (f.state === "insufficient") return { actions: ["supply", "notApplicable"], note: null };
  if (f.state !== "fail") return { actions: [], note: null };
  if (f.waivable) return { actions: ["waive"], note: null };
  return { actions: [], note: f.waiverBlockedReason ?? "核心没给不能豁免的原因" };
}

export interface Notice {
  /** ↻ 还在路上，▲ 没有结果也不会自己来 */
  tone: "progress" | "fail";
  /** 哪一步不可用 */
  title: string;
  /** 为什么 */
  why: string;
  /** 用户能做什么 */
  todo: string;
  /** 核心或连接给的原话，没有就不显示 */
  detail?: string;
}

const RETRY = "稍后点「重新查询」。";

// 键受生成类型约束：协议加了原因，这里不补就编译不过
const UNAVAILABLE: Record<UnavailableReason, Omit<Notice, "detail">> = {
  computing: { tone: "progress", title: "正在核验", why: "核心正在计算这份工程的结果。", todo: RETRY },
  awaitingSnapshot: {
    tone: "progress",
    title: "等待工程快照",
    why: "核心还在读取工程的当前内容，读完才能核验。",
    todo: RETRY,
  },
  releasing: { tone: "progress", title: "正在把工程交给你", why: "交出期间核验暂停。", todo: RETRY },
  reclaiming: {
    tone: "progress",
    title: "正在重新核验",
    why: "你改完交回了工程，核心正在按新内容重新核验。",
    todo: RETRY,
  },
  noProject: {
    tone: "fail",
    title: "还没有工程，没法核验",
    why: "核心这条连接上没有绑定工程，没有东西可以核验。",
    todo: "打开一个工程后再点「重新查询」。工程的打开入口还在接入核心。",
  },
  coreError: {
    tone: "fail",
    title: "核验失败",
    why: "核心在核验时出错了。",
    todo: "点「重新查询」重试；还是失败，把下面核心给的原因反馈给开发者。",
  },
};

const ERROR: Record<ErrorCause, Omit<Notice, "detail">> = {
  notWired: {
    tone: "fail",
    title: "核验功能未接入",
    why: "这个核心不认识核验查询：它比桌面旧，或者是演示用的 mock 核心。",
    todo: "换用带核验功能的核心：用 --core=<核心可执行文件> 启动。",
  },
  connection: {
    tone: "fail",
    title: "没连上核心",
    why: "桌面和核心之间的连接没建起来或断了，查不了核验结果。",
    todo: "确认核心可执行文件能运行，再点「重新查询」，会重新拉起核心。",
  },
  failed: {
    tone: "fail",
    title: "核验查询失败",
    why: "核心拒绝了这次查询。",
    todo: "点「重新查询」重试。",
  },
};

/** 报告拿不到时给人看的三句话：哪一步、为什么、能做什么。没有报告的状态都不能显示成空白或通过 */
export function notice(view: Exclude<PanelView, { kind: "ready" }>): Notice {
  if (view.kind === "unavailable")
    return { ...UNAVAILABLE[view.reason], ...(view.message && { detail: view.message }) };
  return { ...ERROR[view.cause], detail: view.detail };
}
