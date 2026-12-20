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

/** 宿主工具的动作；`args` 缺失（参数太长没发）时只写动作 */
const ACTIONS: Record<string, (a: Args) => string> = {
  workspace_status: () => "查看工程状态",
  workspace_fingerprints: () => "计算文件指纹",
  workspace_list_files: (a) => `列出文件${text(a.prefix) ? `：${shorten(text(a.prefix) as string)}` : ""}`,
  workspace_read_file: (a) => `读取文件${text(a.path) ? `：${shorten(text(a.path) as string)}` : ""}`,
  workspace_create_workcopy: (a) =>
    `建工作副本${quoted(a.runId)}${text(a.scope) ? `（范围 ${shorten(text(a.scope) as string)}）` : ""}`,
  workspace_diff_workcopy: (a) => `对比工作副本${quoted(a.runId)}和工程原件`,
  workspace_promote_workcopy: (a) => `把工作副本${quoted(a.runId)}转正，写入工程`,
  workspace_discard_workcopy: (a) => `丢弃工作副本${quoted(a.runId)}`,
  workspace_handover_to_user: () => "把控制权交给你手改",
  workspace_reclaim_from_user: () => "收回控制权",
  workspace_record_evidence: (a) => `记录证据${quoted(a.subject)}`,
  workspace_list_evidence: () => "查看已记录的证据",
  workspace_audit_log: () => "查看审计日志",
  workspace_export_bundle: () => "导出交付包",
  plugins_list: () => "查看插件",
  plugins_verify_tool_pins: (a) => `核对插件工具的钉住${quoted(a.pluginId)}`,
  pack_read: (a) => `读取数据包文件${text(a.path) ? `：${shorten(text(a.path) as string)}` : ""}`,
  exec_project_command: (a) =>
    `运行命令${text(a.command) ? `：${shorten(text(a.command) as string, 80)}` : ""}`,
  delegate_subagent: (a) => `请子 Agent${quoted(a.agent)}做一件事`,
};

/** 插件工具在宿主里叫 `<插件>__<工具>` */
function pluginAction(name: string): string | undefined {
  const at = name.indexOf("__");
  if (at <= 0) return undefined;
  const plugin = name.slice(0, at).split(".").at(-1) ?? name.slice(0, at);
  return `调用插件 ${plugin} 的 ${name.slice(at + 2)}`;
}

export function summarizeCall(tool: Pick<Tool, "name" | "args">): string {
  return ACTIONS[tool.name]?.(tool.args ?? {}) ?? pluginAction(tool.name) ?? `调用 ${tool.name}`;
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
  /** 结果一句话；还在跑或被拦下时没有 */
  outcome?: string;
  state: ToolState;
}

export function summarizeTool(tool: Tool): ToolSummary {
  const action = summarizeCall(tool);
  if (tool.blocked) return { action, outcome: `已拦截：${firstLine(tool.blocked)}`, state: "blocked" };
  if (!tool.result) return { action, state: "running" };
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
