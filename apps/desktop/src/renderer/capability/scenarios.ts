// 能力页的 mock 剧本：给单测和开发态预览用，生产包里不引用（#101）。
// 能力键、名字、谁在用都是示例，不是嘉立创适配器的实测清单：适配器实际有哪些能力、各对应哪些规则包，
// 等 Codex 实测（docs/桌面端M1交互.md 待实测表）。升级差异里的方法名同样是示例。
// 只有内置的嘉立创适配器；第三方适配器（D59）只在单测里出现。
import type { CapabilityReport, CapabilityRow, CapabilityView, Origin } from "./model";

const BUILTIN: Origin = { name: "嘉立创适配器", tier: "builtin" };
const TYPES = "@jlceda/pro-api-types";
const BUILD = "4.1.123.e61f456f";
const CHECKED = "2026-12-09T14:20:00+08:00";

const verified = (build = BUILD, at = CHECKED) => ({ kind: "verified", build, at }) as const;

const row = (
  r: Omit<CapabilityRow, "declaredFrom" | "origin" | "usedBy" | "impact"> & Partial<CapabilityRow>,
) => ({ declaredFrom: TYPES, origin: BUILTIN, usedBy: [], impact: null, ...r }) satisfies CapabilityRow;

const DOC_API = "doc api";

/** 一次连接后的结果：M1 只探用到的能力，所以用到的有已核也有没过，没用到的停在没探过 */
export const ROWS: CapabilityRow[] = [
  row({
    key: "project.fork",
    name: "复制工作副本",
    status: verified(),
    usedBy: [
      { kind: "feature", name: "工作副本（D49）" },
      { kind: "gate", name: "交付前核对" },
    ],
    impact: "没有它就不能在副本上改，所有写入都停下",
  }),
  row({
    key: "schematic.read",
    name: "读原理图",
    status: verified(),
    usedBy: [
      { kind: "pack", name: "电源完整性" },
      { kind: "pack", name: "上拉与电平" },
    ],
    impact: "读不到原理图，依赖网表的规则包都变成没覆盖",
  }),
  row({
    key: "pcb.read",
    name: "读 PCB",
    status: verified(),
    usedBy: [
      { kind: "pack", name: "电源完整性" },
      { kind: "pack", name: "装配" },
    ],
    impact: "读不到 PCB，爬电距离、布线类规则没覆盖",
  }),
  row({
    key: "schematic.write",
    name: "写原理图",
    status: verified(),
    usedBy: [{ kind: "feature", name: "改原理图（放件、连线、改标注）" }],
    impact: "不能改原理图，只能读和核验",
  }),
  row({
    key: "export.fab",
    name: "导出制造文件",
    status: verified(),
    usedBy: [{ kind: "gate", name: "下单闸门" }],
    impact: "拿不到 Gerber、BOM 和坐标，下单闸门不能定稿",
  }),
  row({
    key: "drc.detail",
    name: "官方 DRC 明细（带坐标）",
    declaredFrom: DOC_API,
    status: {
      kind: "failed",
      build: BUILD,
      at: CHECKED,
      reason: "返回的违规里没有坐标字段",
    },
    usedBy: [{ kind: "pack", name: "嘉立创官方检查" }],
    impact: "官方 DRC 的发现定位不了，只出对象卡片；不挡闸门",
  }),
  row({
    key: "enclosure.3d",
    name: "3D 外壳与装配",
    declaredFrom: null,
    origin: null,
    status: { kind: "undeclared" },
    usedBy: [{ kind: "pack", name: "装配" }],
    impact: "装配包的外壳干涉规则没覆盖，计入下单闸门的「没覆盖」",
  }),
  row({
    key: "export.dsn",
    name: "导出布线 DSN",
    declaredFrom: `${DOC_API}（PCB_ManufactureData.getDsnFile，beta）`,
    status: { kind: "present" },
    impact: "不能交给外部布线器",
  }),
  row({
    key: "export.ipc2581",
    name: "导出 IPC-2581",
    status: { kind: "absent", checkedAt: CHECKED },
    impact: "按生产文件对账（D55）时少一种来源",
  }),
  row({
    key: "sim.spice",
    name: "调用 NGSpice 仿真",
    declaredFrom: DOC_API,
    status: { kind: "declared" },
    impact: "热插拔的瞬态场景只能走我们自己的仿真器（D20）",
  }),
];

const REPORT: CapabilityReport = {
  eda: { name: "嘉立创EDA", client: { version: "4.1.123", build: BUILD } },
  adapter: { id: "jlceda-cli", version: "0.1.0", origin: BUILTIN },
  connection: { kind: "connected" },
  transaction: "emulated",
  checkedAt: CHECKED,
  rows: ROWS,
  diff: null,
};

const NEW_BUILD = "4.1.131.a09b3c7e";
const NEW_AT = "2026-12-12T09:05:00+08:00";

/** 客户端升级后：已核按构建号缓存，重新探过；坐标那项过了，写 PCB 那项没过 */
const UPGRADED: CapabilityReport = {
  ...REPORT,
  eda: { name: "嘉立创EDA", client: { version: "4.1.131", build: NEW_BUILD } },
  checkedAt: NEW_AT,
  rows: ROWS.map((r) => {
    if (r.key === "drc.detail") return { ...r, status: verified(NEW_BUILD, NEW_AT) };
    if (r.key === "pcb.read")
      return {
        ...r,
        status: {
          kind: "failed" as const,
          build: NEW_BUILD,
          at: NEW_AT,
          reason: "读出的图元缺少层字段，解析不了",
        },
      };
    if (r.status.kind === "verified") return { ...r, status: verified(NEW_BUILD, NEW_AT) };
    if (r.status.kind === "absent") return { ...r, status: { kind: "absent" as const, checkedAt: NEW_AT } };
    return r;
  }),
  diff: {
    from: { version: "4.1.123", build: BUILD },
    to: { version: "4.1.131", build: NEW_BUILD },
    methods: {
      added: ["pcb_Drc.getRuleSet", "pcb_Net.getNetRules"],
      removed: ["sys_Legacy.exportPads"],
      changed: ["pcb_Drc.checkDetailed（多了 includeCoordinates 参数）"],
    },
    newlyVerified: ["drc.detail"],
    dropped: ["pcb.read"],
  },
};

export const SCENARIOS: Record<string, CapabilityView> = {
  capability: { kind: "ready", report: REPORT, detecting: false },
  capabilityUpgraded: { kind: "ready", report: UPGRADED, detecting: false },
  capabilityNotConnected: {
    kind: "ready",
    report: {
      ...REPORT,
      connection: { kind: "notConnected", reason: "客户端没有响应（doctor 超时）" },
    },
    detecting: false,
  },
  capabilityNotFound: {
    kind: "ready",
    report: {
      ...REPORT,
      eda: { name: "嘉立创EDA", client: null },
      connection: { kind: "notFound", reason: "没有找到 lceda-pro.exe，设置里指一下安装位置" },
      checkedAt: null,
      // 没连上客户端，本机什么都没查过：只剩适配器的声明
      rows: ROWS.map((r) =>
        r.status.kind === "undeclared" ? r : { ...r, status: { kind: "declared" as const } },
      ),
    },
    detecting: false,
  },
  capabilityDetecting: { kind: "ready", report: REPORT, detecting: true },
  capabilityFirstDetect: { kind: "detecting" },
};
