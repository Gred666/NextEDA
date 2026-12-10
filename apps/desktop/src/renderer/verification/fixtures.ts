// 核验结果的样例数据：给单测和开发态预览用，生产包里不引用（#63）。
// 覆盖按 docs/桌面端M1交互.md 第五节的 mock 剧本：全覆盖、装配包缺 3D 外壳的盲区、用户关掉的 EMC 包、
// 只有警告级缺数据的包；另加一个没开的可选包。
import type { CoverageView, FindingView, ObjectView, ReportView } from "./model";

const pack = (id: string, name: string) => ({ id, name });
const POWER = pack("power", "电源完整性");
const PULLUP = pack("pullup", "上拉与电平");
const ASSEMBLY = pack("assembly", "装配");
const EMC = pack("emc", "EMC");
const RF = pack("rf", "射频");

const part = (label: string, place: string | null, id = label): ObjectView => ({
  key: `jlc:${place ?? "?"}:${id}`,
  kind: "component",
  label,
  place,
});

const finding = (
  f: Omit<FindingView, "blocksGate" | "waivable" | "sources"> & Partial<FindingView>,
): FindingView => ({
  blocksGate: false,
  waivable: false,
  sources: { rule: [], fact: [] },
  ...f,
});

export const FINDINGS: FindingView[] = [
  finding({
    id: "f-ldo-dropout",
    rule: { id: "power.ldo-dropout", name: "LDO 压差", version: "1.0.0" },
    pack: POWER,
    severity: "error",
    state: "fail",
    reason: "U2 输入 3.4 V 时压差不够，输出掉到 3.1 V",
    objects: [part("U2", "原理图 第 1 页"), part("U2", "顶层", "pcb-u2")],
    measure: { value: 0.3, limit: 0.45, margin: -0.15, unit: "V" },
    sources: {
      rule: [{ kind: "process", document: "LDO 选型规则", revision: "1.0.0", locator: "压差余量" }],
      fact: [
        {
          kind: "datasheet",
          document: "AMS1117 手册",
          revision: "Rev 1.3",
          page: 3,
          locator: "Dropout Voltage",
        },
      ],
    },
    blocksGate: true,
    waivable: true,
  }),
  finding({
    id: "f-mains-creepage",
    rule: { id: "power.mains-creepage", name: "市电爬电距离", version: "1.0.0" },
    pack: POWER,
    severity: "blocker",
    state: "fail",
    reason: "L 和 3V3 之间爬电距离 2.1 mm，要求 ≥ 3.0 mm",
    objects: [part("J1", "顶层")],
    measure: { value: 2.1, limit: 3, margin: -0.9, unit: "mm" },
    sources: {
      rule: [{ kind: "standard", document: "GB 4943.1-2022", revision: "2022", locator: "表 G.12" }],
      fact: [{ kind: "measurement", document: "PCB 实测", revision: "快照 3", locator: "J1 与 U1 之间" }],
    },
    blocksGate: true,
    waiverBlockedReason: "市电高压阻断项不能豁免，逐项确认（D36、D39）",
  }),
  finding({
    id: "f-ldo-thermal",
    rule: { id: "power.ldo-thermal", name: "LDO 结温", version: "1.0.0" },
    pack: POWER,
    severity: "error",
    state: "insufficient",
    reason: "缺 U2 的结到环境热阻 θJA",
    objects: [part("U2", "原理图 第 1 页")],
    blocksGate: true,
  }),
  finding({
    id: "f-decoupling",
    rule: { id: "power.decoupling", name: "去耦电容", version: "1.0.0" },
    pack: POWER,
    severity: "warning",
    state: "pass",
    reason: "U2 输入、输出各有 10 µF",
    objects: [part("C3", "原理图 第 1 页"), part("C4", "原理图 第 1 页")],
  }),
  finding({
    id: "f-i2c-pullup",
    rule: { id: "pullup.i2c", name: "I²C 上拉", version: "1.0.0" },
    pack: PULLUP,
    severity: "error",
    state: "pass",
    reason: "R1 10 kΩ 上拉到 3V3，依据 SHT40 手册 p.2",
    objects: [part("R1", "原理图 第 2 页")],
    measure: { value: 10, limit: 10, margin: 0, unit: "kΩ" },
  }),
  finding({
    id: "f-led-current",
    rule: { id: "pullup.led-current", name: "LED 电流", version: "1.0.0" },
    pack: PULLUP,
    severity: "warning",
    state: "insufficient",
    reason: "缺 D2 的正向压降，按警告级不挡签核",
    objects: [part("D2", null)],
  }),
  finding({
    id: "f-5v-tolerant",
    rule: { id: "pullup.5v-tolerant", name: "5 V 容限", version: "1.0.0" },
    pack: PULLUP,
    severity: "error",
    state: "inapplicable",
    reason: "板上没有 5 V 信号",
    objects: [],
  }),
];

export const COVERAGE: CoverageView[] = [
  { pack: POWER, status: "full", required: true, reason: "全部规则都跑了" },
  { pack: PULLUP, status: "partial", required: true, reason: "LED 电流缺数据（警告级）" },
  {
    pack: ASSEMBLY,
    rule: { id: "assembly.enclosure-3d", name: "外壳干涉" },
    status: "blind",
    required: true,
    reason: "嘉立创适配器不支持 3D 外壳（D43）",
    capability: "enclosure.3d",
  },
  { pack: EMC, status: "disabled", required: true, reason: "你在 12-08 关掉的：「先不看 EMC」" },
  { pack: RF, status: "disabled", required: false, reason: "板上没有射频，默认不开" },
];

/** 挡签核：四类各有成员 */
export const BLOCKED: ReportView = {
  projectId: "p-sht40",
  snapshotHash: "sha256:4be1",
  standing: { kind: "current" },
  gate: {
    verdict: "blocked",
    unwaivedFailures: ["f-ldo-dropout", "f-mains-creepage"],
    gatingInsufficient: ["f-ldo-thermal"],
    coverageGaps: [{ pack: "assembly", rule: "assembly.enclosure-3d" }],
    requiredPacksDisabled: ["emc"],
  },
  findings: FINDINGS,
  coverage: COVERAGE,
};

/** 放行：只剩警告级缺数据，覆盖表记部分覆盖；可选包没开不挡 */
export const PASSED: ReportView = {
  projectId: "p-sht40",
  snapshotHash: "sha256:9c07",
  standing: { kind: "current" },
  gate: {
    verdict: "pass",
    unwaivedFailures: [],
    gatingInsufficient: [],
    coverageGaps: [],
    requiredPacksDisabled: [],
  },
  findings: FINDINGS.filter((f) => !f.blocksGate),
  coverage: COVERAGE.filter((c) => c.pack.id === "pullup" || c.pack.id === "rf"),
};

/** 用户持球时的历史结果 */
export const HISTORICAL: ReportView = {
  ...BLOCKED,
  standing: { kind: "historical", epoch: 3, since: "2026-12-09T10:20:00+08:00" },
};
