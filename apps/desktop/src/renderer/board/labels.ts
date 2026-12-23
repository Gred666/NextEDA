// 宿主给的英文值翻成人话（项目菜单和检查页用）。纯函数，好单测。
import type { BoardEvidence, BoardStatus, HostStatus, WorkerState } from "../../shared/agent-protocol";

/**
 * 界面看到的宿主状态。宿主状态只在助手进程就绪时报上来：进程在启动（打开、信任项目后都会重启）或已退出时，
 * 宿主的情况不知道，不能当成「没有宿主程序」，否则每次打开项目都会闪一下「没有找到…请重新安装」。
 */
export type HostView = HostStatus | { state: "starting" } | { state: "stopped" };

export const hostView = (worker: WorkerState): HostView =>
  worker.phase === "ready" ? worker.host : { state: worker.phase === "starting" ? "starting" : "stopped" };

/** 顶栏的项目状态 */
export function hostLabel(host: HostView, hasProject: boolean): string {
  if (host.state === "connected") return "项目已连接";
  if (host.state === "failed") return "项目连接失败";
  if (!hasProject) return "还没有打开项目";
  if (host.state === "starting") return "正在连接项目…";
  if (host.state === "stopped") return "助手已退出，项目没有连上";
  return "没有找到读取工程的程序";
}

export const SOURCE_LABEL: Record<string, string> = {
  measurement: "用仪器或实物量过",
  tool: "检查程序跑出来的",
  datasheet: "对照器件手册原页核的",
  user: "你确认过",
  inference: "AI 推断的，没有实际核过",
  unverified: "还没有人核过",
};

export const sourceLabel = (source: string) => SOURCE_LABEL[source] ?? source;

export const verdictLabel = (verdict: string) =>
  ({ pass: "通过", fail: "没通过", insufficient: "资料不够，下不了结论", unverified: "还没核" })[verdict] ??
  verdict;

export function handoverLabel(status: Pick<BoardStatus, "mode" | "handoverMode">): string {
  if (status.mode === "readonly" || status.handoverMode === "readonly") return "只读，助手不写";
  if (status.handoverMode === "user_editing") return "你在手改，助手暂停写入";
  if (status.handoverMode === "host_controlled") return "助手可以动手";
  return status.handoverMode || "未知";
}

export const modeLabel = (mode: string) =>
  mode === "readonly" ? "只读" : mode === "managed" ? "受管（改动先在工作副本里做）" : mode || "未知";

/** 宿主给的失效原因是英文一句话，如 `bound file modified: hardware/b/board.txt` */
export function staleReason(reason: string): string {
  const m = /^bound file (modified|removed|added|changed): (.+)$/.exec(reason);
  if (!m) return reason;
  const verb = { modified: "改了", removed: "删了", added: "新增了", changed: "变了" }[m[1] as string];
  return `${verb} ${m[2]}`;
}

export type EvidenceMark = "pass" | "fail" | "none";

/** 失效的证据不能再读成「通过」：一律画成虚线圈 */
export function evidenceMark(e: Pick<BoardEvidence, "verdict" | "stale">): EvidenceMark {
  if (e.stale) return "none";
  return e.verdict === "pass" ? "pass" : e.verdict === "fail" ? "fail" : "none";
}

/** 清单里的签名状态：不把 `unsigned` 之类的英文原样给人看 */
export const signatureLabel = (status: string) =>
  ({ "unsigned-local": "本机自带，未签名", unsigned: "未签名", official: "官方签名" })[status] ??
  "签名状态未知";
export const kindLabel = (kind: string) =>
  kind === "process" ? "功能插件" : kind === "pack" ? "知识包" : "插件";
