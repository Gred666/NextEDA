// EDA 能力页的视图模型：桌面自己的形状，不是协议类型（#101，做法同 #63）。
// 协议里还没有查询能力表的方法；Codex 的 `contract` PR 合入后，由适配层把生成类型转成这里的类型，
// 页面只认这里，换数据源不动页面。状态、来源和信任等级都由核心和宿主给，这里只存，不推断。

/** 适配器来源的信任等级（D59）。第三方适配器自报只到「声明」，「已核」只能由宿主在用户本机测出 */
export type TrustTier = "builtin" | "thirdParty";

export interface Origin {
  /** 给人看的来源，例如「嘉立创适配器」 */
  name: string;
  tier: TrustTier;
}

export type Connection =
  | { kind: "connected" }
  /** 找到了客户端，但没连上（没启动、版本不符、端口不通……） */
  | { kind: "notConnected"; reason: string }
  | { kind: "notFound"; reason: string };

/** 事务等级（D52 第 6 条）：原生、模拟、无。三档写后都要回读核对 */
export type TransactionGrade = "native" | "emulated" | "none";

export interface ClientId {
  version: string;
  build: string;
}

/**
 * 一项能力在本机走到哪一步（D52：声明、在场、已核）。
 * 「探过但没过」（absent、failed）和「还没探过」（declared、present）是不同的状态：
 * M1 只探用到的能力，没用到的会停在还没探过。
 */
export type CapabilityStatus =
  /** 适配器的清单里没有这项（核心登记了这个能力，适配器不提供） */
  | { kind: "undeclared" }
  /** 适配器声明了，本机还没查在场 */
  | { kind: "declared" }
  /** 查过：本机的客户端构建里没有这个接口 */
  | { kind: "absent"; checkedAt: string }
  /** 本机有这个接口，还没跑一致性探针 */
  | { kind: "present" }
  /** 在场，探针跑过但没过 */
  | { kind: "failed"; build: string; at: string; reason: string }
  /** 宿主在这台机器、这个构建上测过 */
  | { kind: "verified"; build: string; at: string };

export type ConsumerKind = "pack" | "gate" | "feature";

export interface Consumer {
  kind: ConsumerKind;
  name: string;
}

export interface CapabilityRow {
  /** 机器键，核心登记，例如 `pcb.read`；覆盖矩阵的盲区用它指过来 */
  key: string;
  /** 给人看的名字 */
  name: string;
  status: CapabilityStatus;
  /** 声明来自哪，例如「`@jlceda/pro-api-types`」；适配器没声明时为 null */
  declaredFrom: string | null;
  /** 谁声明的；适配器没声明时为 null */
  origin: Origin | null;
  /** 依赖这项能力的规则包、闸门和功能；空表示这个工程没用到 */
  usedBy: Consumer[];
  /** 核心给的一句话：这项不够时会怎样。具体哪些覆盖行因它成了盲区，看覆盖矩阵里的 `capability` 键 */
  impact: string | null;
}

/** 客户端升级后的差异报告（D52 第 5 条）：原生方法的增删改，和能力状态的变化 */
export interface ClientDiff {
  from: ClientId;
  to: ClientId;
  methods: { added: string[]; removed: string[]; changed: string[] };
  /** 这次新变成「已核」的能力键 */
  newlyVerified: string[];
  /** 之前已核、这次不再已核的能力键 */
  dropped: string[];
}

export interface CapabilityReport {
  eda: { name: string; client: ClientId | null };
  adapter: { id: string; version: string; origin: Origin };
  connection: Connection;
  transaction: TransactionGrade;
  /** 最后一次检测的时间（ISO 8601）；还没检测过为 null */
  checkedAt: string | null;
  rows: CapabilityRow[];
  diff: ClientDiff | null;
}

export type CapabilityView =
  /** `detecting` 为 true 时是重新检测中，report 还是上一次的结果 */
  | { kind: "ready"; report: CapabilityReport; detecting: boolean }
  | { kind: "detecting" }
  | { kind: "error"; text: string };
