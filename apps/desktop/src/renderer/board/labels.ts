// 看板上宿主给的英文值翻成人话。纯函数，好单测。
import type { BoardEvidence, BoardStatus } from "../../shared/agent-protocol";

export const SOURCE_LABEL: Record<string, string> = {
  measurement: "实测",
  tool: "原生工具",
  datasheet: "手册原页",
  user: "用户确认",
  inference: "模型推断",
  unverified: "未验证",
};

export const sourceLabel = (source: string) => SOURCE_LABEL[source] ?? source;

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
