// 工具调用的一句话摘要：做了什么、对哪个文件、结果如何。宿主和运行时给的是工具名加 JSON，人读的是这里写的话。
// 认不出的工具退回「调用 <名字>」，永远不丢信息（原文在详情里）。纯函数，好单测。
import { DECLINED } from "../../shared/agent-protocol";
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
  plugins_set_program: (a) => `请你确认${quoted(a.program)}在哪`,
  pack_read: (a) => `查资料${text(a.path) ? `：${shorten(text(a.path) as string)}` : ""}`,
  exec_project_command: (a) =>
    `运行命令${text(a.command) ? `：${shorten(text(a.command) as string, 80)}` : ""}`,
  datasheet_fetch: (a) => `下载手册${hostname(a.url) ? `：${shorten(hostname(a.url) as string)}` : ""}`,
  datasheet_import: () => "收进一份手册",
  delegate_subagent: () => "请一位子助手帮忙",
  search_tools: (a) => `找要用的工具${text(a.query) ? `：${shorten(text(a.query) as string)}` : ""}`,
  read_tool_output: (a) => (text(a.query) ? `在存下的长内容里找${quoted(a.query)}` : "翻看存下的长内容"),
  read_run_file: () => "翻看一份运行记录",
  open_image: () => "打开一张图看",
  submit_review: () => "交出复核结论",
  run_tool_script: (a) => `跑一段脚本${text(a.purpose) ? `：${shorten(text(a.purpose) as string)}` : ""}`,
};

/** 插件工具（`<插件>__<工具>`）用它自己起的名字；没起的说是插件做的一步，保留工具名 */
function pluginAction({ name, title }: Pick<Tool, "name" | "title">): string | undefined {
  const at = name.indexOf("__");
  if (at <= 0) return undefined;
  return title ?? `用插件做一步（${name.slice(at + 2)}）`;
}

export function summarizeCall(tool: Pick<Tool, "name" | "title" | "args">): string {
  return ACTIONS[tool.name]?.(tool.args ?? {}) ?? pluginAction(tool) ?? `调用 ${tool.name}`;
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

/** 运行时没让它执行的英文原话，带内部工具名；展开这一步仍能看到原文 */
function notRunWhy(text: string): string | undefined {
  if (/^Tool ".*" is not permitted for (sub)?agent /.test(text)) return "这个工具现在不能用";
  if (/^Tool ".*" is blocked in untrusted\/readonly project mode\./.test(text)) return "项目是只读的";
  if (/^Tool ".*" does not exist\./.test(text)) return "没有这个工具";
  if (text.startsWith("The call did not run: ")) return "调用内容不完整，没有执行";
  return undefined;
}

/** 没让执行的命令，结果是一整份 JSON，原因在里面 */
function refusedCommand(text: string): string | undefined {
  const data = parseJson(text);
  return data?.executed === false && typeof data.blockedReason === "string" ? data.blockedReason : undefined;
}

export function summarizeTool(tool: Tool): ToolSummary {
  // 子助手的步和主程的混在一起，前面写明是谁做的
  const who = tool.helper ? `子助手${tool.helper > 1 ? ` ${tool.helper}` : ""} · ` : "";
  const action = who + summarizeCall(tool);
  const error = tool.result?.isError ? tool.result.text : "";
  // 重开后摆回来的步骤只有结果的文字，拦下的原因就写在里面
  const blocked = tool.blocked ?? refusedCommand(error);
  // 用户自己在卡上点了不同意：不是出错
  if (/the user did not approve/.test(error) || (blocked ?? error) === DECLINED)
    return { action, outcome: "你没有同意，没有执行", state: "done" };
  const notRun = notRunWhy(blocked ?? error);
  if (blocked || notRun)
    return { action, outcome: `已拦截：${notRun ?? firstLine(blocked ?? "")}`, state: "blocked" };
  if (!tool.result)
    return { action, state: "running", ...(tool.stopped ? { outcome: "停下时还没有结果" } : {}) };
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
