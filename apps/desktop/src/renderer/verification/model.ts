// 核验结果面板的视图模型：桌面自己的形状，不是协议类型（#63）。
// 协议的 verification/report（#51 拍板）合入后，由适配层把生成类型转成这里的类型；面板只认这里。
// 结论、计数、能不能豁免都由核心给，这里只存，不重算（docs/桌面端M1交互.md「共同约定」）。

export type FindingState = "pass" | "fail" | "insufficient" | "inapplicable";
export type Severity = "blocking" | "error" | "warning" | "info";

export interface Named {
  id: string;
  name: string;
}

/** 一个对象引用。原理图和 PCB 的图元 ID 各是各的，同一器件在两边是两个引用，界面按 label 并在一行 */
export interface ObjectView {
  /** 适配器 ID 加对象 ID，只做去重和 React key，不给人看 */
  key: string;
  kind: string;
  /** 位号或网络名 */
  label: string;
  /** 所在页或层；null 表示核心没给，定位不了，只出对象卡片 */
  place: string | null;
}

/** 测量值、限值、余量同一个单位；余量为负就是超限 */
export interface Measure {
  value: number;
  limit: number;
  margin: number;
  unit: string;
}

export interface FindingView {
  id: string;
  rule: Named & { version: string };
  pack: Named;
  severity: Severity;
  state: FindingState;
  /** 核心给的一句话原因 */
  reason: string;
  objects: ObjectView[];
  measure?: Measure;
  /** 核心给的：这条现在挡不挡签核（已豁免的失败为 false）。为 true 的失败、数据不足必须列在闸门对应的成员里，漏列按不能定稿显示 */
  blocksGate: boolean;
  waivable: boolean;
  /** 失败但不能豁免时，核心给的原因 */
  waiverBlockedReason?: string;
}

export type CoverageStatus = "full" | "partial" | "blind" | "disabled";

/** 覆盖矩阵的一行：整个包，或包里的一条规则 */
export interface CoverageView {
  pack: Named;
  rule?: Named;
  status: CoverageStatus;
  /** 该开的包：关了挡签核 */
  required: boolean;
  /** 给人看的原因，例如「嘉立创适配器不支持 3D 外壳」 */
  reason: string;
  /** 盲区是因适配器缺某项能力造成时，那项能力的机器键（docs/桌面端M1交互.md 第五节）；原因文字靠它跳到能力页 */
  capability?: string;
}

export interface CoverageKey {
  pack: string;
  rule?: string;
}

/** 闸门：结论和每类成员都由核心给；成员是发现 ID、覆盖行或包 ID，计数就是长度 */
export interface GateView {
  verdict: "pass" | "blocked";
  unwaivedFailures: string[];
  gatingInsufficient: string[];
  coverageGaps: CoverageKey[];
  requiredPacksDisabled: string[];
}

/** 当前结果，或用户持球时核心标的历史结果（交出时的快照，带球权 epoch） */
export type Standing = { kind: "current" } | { kind: "historical"; epoch: number; since: string };

export interface ReportView {
  projectId: string;
  snapshotHash: string;
  standing: Standing;
  gate: GateView;
  findings: FindingView[];
  coverage: CoverageView[];
}

export type UnavailableReason = "computing" | "awaitingSnapshot" | "reclaiming" | "noProject";

export type PanelView =
  | { kind: "ready"; report: ReportView }
  | { kind: "unavailable"; reason: UnavailableReason; text: string }
  | { kind: "error"; text: string };
