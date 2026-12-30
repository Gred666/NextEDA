// 工具调用的一句话摘要：做了什么、对哪个文件、结果如何。宿主和运行时给的是工具名加 JSON，人读的是这里写的话。
// 认不出的工具退回「调用 <名字>」，永远不丢信息（原文在详情里）。纯函数，好单测。
import type { AgentPart } from "./chat-state";

type Tool = Extract<AgentPart, { type: "tool" }>;
type Args = Record<string, unknown>;

const text = (v: unknown): string | undefined =>
  typeof v === "string" && v.trim() !== "" ? v.trim() : undefined;
const shorten = (s: string, max = 60) => (s.length > max ? `${s.slice(0, max)}…` : s);
const quoted = (v: unknown) => {
  const t = text(v);
  return t ? `「${shorten(t)}」` : "";
};

/** 网址里的域名；不是网址就不写 */
function hostname(url: unknown): string | undefined {
  return typeof url === "string" && URL.canParse(url) ? new URL(url).hostname : undefined;
}

/** 宿主和运行时工具做的事，用普通话说；`args` 缺失（参数太长没发）时只写动作 */
const ACTIONS: Record<string, (a: Args) => string> = {
  workspace_status: () => "查看工程状态",
  workspace_fingerprints: () => "核对文件有没有变过",
  workspace_list_files: (a) => `列出文件${text(a.prefix) ? `：${shorten(text(a.prefix) as string)}` : ""}`,
  workspace_read_file: (a) => `读取文件${text(a.path) ? `：${shorten(text(a.path) as string)}` : ""}`,
  workspace_create_workcopy: (a) =>
    `做一份副本，改动先在副本里做${text(a.scope) ? `（${shorten(text(a.scope) as string)}）` : ""}`,
  workspace_diff_workcopy: () => "对比副本和你的工程",
  workspace_promote_workcopy: () => "把改动写进你的工程",
  workspace_discard_workcopy: () => "丢掉这份副本",
  workspace_handover_to_user: () => "把工程交给你手改",
  workspace_reclaim_from_user: () => "接回工程接着做",
  workspace_record_evidence: (a) => `记下结论${quoted(a.subject)}`,
  workspace_list_evidence: () => "查看记下的结论",
  workspace_confirm_signer: (a) =>
    text(a.name) ? `请你确认${quoted(a.name)}签的结论算不算数` : "请你确认不再采用一位同事签的结论",
  workspace_recheck_plan: () => "列出改图后要重做的检查",
  workspace_audit_log: () => "查看操作记录",
  workspace_export_bundle: () => "导出交付包",
  plugins_list: () => "查看插件",
  plugins_verify_tool_pins: () => "请你核对插件要用的工具",
  pack_read: (a) => `查资料${text(a.path) ? `：${shorten(text(a.path) as string)}` : ""}`,
  exec_project_command: (a) =>
    `运行命令${text(a.command) ? `：${shorten(text(a.command) as string, 80)}` : ""}`,
  datasheet_fetch: (a) => `下载手册${hostname(a.url) ? `：${shorten(hostname(a.url) as string)}` : ""}`,
  datasheet_import: () => "收进一份手册",
  delegate_subagent: () => "请一位子助手帮忙",
  search_tools: (a) => `找要用的工具${text(a.query) ? `：${shorten(text(a.query) as string)}` : ""}`,
  run_tool_script: (a) => `跑一段脚本${text(a.purpose) ? `：${shorten(text(a.purpose) as string)}` : ""}`,
};

/** 官方插件的工具（插件清单和插件源码里的名字） */
const PLUGIN_ACTIONS: Record<string, string | ((a: Args) => string)> = {
  experience_query: "查经验库",
  experience_write: (a) =>
    a.action === "revoke" ? "撤下经验库里的内容" : a.action === "export" ? "导出经验库备份" : "记进经验库",
  jlceda_probe: "检查嘉立创EDA 装好没有",
  jlceda_inspect_api_drift: "核对嘉立创的接口有没有变",
  jlceda_read_board: "读嘉立创里的原理图和 PCB",
  jlceda_check_design: "跑嘉立创的规则检查",
  jlceda_apply_changes: "在嘉立创里改原理图",
  jlceda_plan_schematic: "排原理图怎么画",
  jlceda_apply_schematic: "在嘉立创里画原理图",
  jlceda_read_ratlines: "看哪些线还没布",
  jlceda_apply_pcb: "在嘉立创里摆放和布线",
  jlceda_export_manufacturing: "导出生产文件",
  jlceda_export_schematic: "导出原理图准备审查",
  jlceda_export_3d: "导出 3D 模型",
  jlceda_render_visuals: "出图",
  jlceda_search_parts: "在嘉立创查料",
  jlceda_read_parts: "按编号读嘉立创元件库",
  jlceda_diff_snapshots: "对比改前和改后",
  jlceda_object_fingerprints: "核对器件和走线有没有改过",
  schreview_run: "按清单评审原理图",
  schreview_merge: "汇总评审结果",
  bringup_checklist: "列出首次上电要量什么",
  bringup_check_readings: "比对实测读数",
  mfg_inspect_pack: "查看生产文件",
  mfg_cross_check: "核对生产文件和板子",
  mfg_pad_copper: "量焊盘连着的铜",
  mfg_draw_board: "画出板子的样子",
  mfg_dfm_check: "按板厂工艺限值预检生产文件",
  imp_solve: "算走线阻抗",
  imp_check_board: "检查板子的阻抗和回流路径",
  ngspice_probe: "检查仿真器",
  ngspice_run: "跑电路仿真",
  ngspice_buck_analyze: "仿真降压电路",
  ngspice_check_netlist_models: "核对仿真模型",
  datasheet_check_selection: "核对选型",
  datasheet_extract: "从器件手册里抽参数",
  datasheet_read_text: "读器件手册",
  datasheet_scan: "扫一遍器件手册",
  datasheet_crop: "截取手册里的图表",
  stock_check: "查库存和价格",
  meter_read: "读万用表的数",
  device_identify: "认一认台面上的仪器",
  device_read: "读仪器的数",
  device_capture: "用示波器采一次波形",
  device_apply: "改电源的输出",
};

/** 插件工具在宿主里叫 `<插件>__<工具>`；不认识的说是插件做的一步，保留工具名 */
function pluginAction(name: string, args: Args): string | undefined {
  const at = name.indexOf("__");
  if (at <= 0) return undefined;
  const tool = name.slice(at + 2);
  const label = PLUGIN_ACTIONS[tool];
  if (typeof label === "function") return label(args);
  return label ?? `用插件做一步（${tool}）`;
}

export function summarizeCall(tool: Pick<Tool, "name" | "args">): string {
  const args = tool.args ?? {};
  return ACTIONS[tool.name]?.(args) ?? pluginAction(tool.name, args) ?? `调用 ${tool.name}`;
}

/** 这几步合起来在做什么：有画图、改图、摆放的就说它，只是查东西就说查 */
export function stepsVerb(tools: readonly Pick<Tool, "name">[]): string {
  const names = tools.map((t) => t.name.split("__").at(-1));
  if (names.includes("jlceda_apply_schematic")) return "画图";
  if (names.includes("jlceda_apply_changes")) return "改图";
  if (names.includes("jlceda_apply_pcb")) return "布板";
  if (names.some((n) => n === "jlceda_check_design" || n === "mfg_cross_check" || n === "schreview_run"))
    return "检查";
  return "";
}

/** 毫秒写成人话；不到 1 秒不写 */
export function spent(ms: number): string | undefined {
  const seconds = Math.round(ms / 1000);
  if (seconds < 1) return undefined;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return minutes === 0 ? `${seconds} 秒` : rest === 0 ? `${minutes} 分` : `${minutes} 分 ${rest} 秒`;
}

function parseJson(raw: string): Args | undefined {
  try {
    const v: unknown = JSON.parse(raw);
    return typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Args) : undefined;
  } catch {
    return undefined;
  }
}

const firstLine = (raw: string) => shorten(raw.trim().split(/\r?\n/, 1)[0] ?? "", 100);

export type ToolState = "running" | "done" | "failed" | "blocked";

export interface ToolSummary {
  /** 做了什么、对哪个文件 */
  action: string;
  /** 结果一句话；还在跑时没有 */
  outcome?: string;
  state: ToolState;
}

export function summarizeTool(tool: Tool): ToolSummary {
  // 子助手的步和主程的混在一起，前面写明是谁做的
  const who = tool.helper ? `子助手${tool.helper > 1 ? ` ${tool.helper}` : ""} · ` : "";
  const action = who + summarizeCall(tool);
  if (tool.blocked) {
    // 这一条是运行时的英文原话，带内部工具名；展开这一步仍能看到原文
    const why = / is not permitted for (sub)?agent /.test(tool.blocked)
      ? "这个工具现在不能用"
      : /^Tool ".*" does not exist\./.test(tool.blocked)
        ? "没有这个工具"
        : tool.blocked.startsWith("The call did not run: ")
          ? "调用内容不完整，没有执行"
          : firstLine(tool.blocked);
    return { action, outcome: `已拦截：${why}`, state: "blocked" };
  }
  if (!tool.result)
    return { action, state: "running", ...(tool.stopped ? { outcome: "停下时还没有结果" } : {}) };
  // 用户自己在卡上点了不同意：不是出错
  if (tool.result.isError && /the user did not approve/.test(tool.result.text))
    return { action, outcome: "你没有同意，没有执行", state: "done" };
  if (tool.result.isError) {
    return { action, outcome: `失败：${firstLine(tool.result.text) || "没有说明"}`, state: "failed" };
  }
  return { action, outcome: summarizeResult(tool.name, tool.result.text), state: "done" };
}

/** 能从结果里读出数就读出来，读不出就只说完成；不猜 */
function summarizeResult(name: string, raw: string): string {
  const data = parseJson(raw);
  if (name === "workspace_list_files" && Array.isArray(data?.files)) {
    return `${data.files.length} 个文件${data.truncated === true ? "（列表被截断）" : ""}`;
  }
  if (name === "workspace_list_evidence" && Array.isArray(data?.evidence))
    return `${data.evidence.length} 条证据`;
  if (name === "workspace_create_workcopy" && typeof data?.fileCount === "number")
    return `完成，复制了 ${data.fileCount} 个文件`;
  if (name === "plugins_list" && Array.isArray(data?.plugins)) return `${data.plugins.length} 个插件`;
  if (name === "workspace_status" && typeof data?.fileCount === "number") {
    const stale =
      typeof data.staleEvidenceCount === "number" && data.staleEvidenceCount > 0
        ? `，${data.staleEvidenceCount} 条证据已失效`
        : "";
    return `${data.fileCount} 个文件${stale}`;
  }
  if (name === "exec_project_command")
    return raw.trim() === "" ? "完成，没有输出" : `完成：${firstLine(raw)}`;
  return "完成";
}
