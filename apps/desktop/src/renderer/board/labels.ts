// 宿主给的英文值翻成人话（项目菜单和检查页用）。纯函数，好单测。
import type {
  BoardEvidence,
  BoardEvidenceOriginals,
  BoardEvidenceReview,
  BoardRecheckStep,
  BoardRequirementRow,
  BoardStatus,
  HostStatus,
  SignerTrust,
  WorkerState,
} from "../../shared/agent-protocol";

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
  const bound = /^bound file (modified|removed|added|changed): (.+)$/.exec(reason);
  if (bound) {
    const verb = { modified: "改了", removed: "删了", added: "新增了", changed: "变了" }[bound[1] as string];
    return `${verb} ${bound[2]}`;
  }
  const artifact = /^artifact (changed|missing): (.+)$/.exec(reason);
  if (artifact) {
    return `${artifact[1] === "missing" ? "产物缺失" : "产物变了"} ${artifact[2]}`;
  }
  const sliceSource = /^slice source changed; re-export needed: (.+)$/.exec(reason);
  if (sliceSource) return `源文件已改，需重新切分导出 ${sliceSource[1]}`;
  const sliceRemoved = /^slice removed: (.+)$/.exec(reason);
  if (sliceRemoved) return `切分项已移除 ${sliceRemoved[1]}`;
  const slice = /^slice changed: (.+)$/.exec(reason);
  if (slice) return `切分内容变了 ${slice[1]}`;
  const req = /^requirement (.+?) changed(?::.*)?$/.exec(reason);
  if (req) return `需求 ${req[1]} 的内容改了`;
  const dec = /^decision (.+?) changed(?::.*)?$/.exec(reason);
  if (dec) return `决策 ${dec[1]} 的内容改了`;
  if (/^tampered\b/i.test(reason)) return "签名或内容校验失败";
  return reason;
}

export type EvidenceMark = "pass" | "fail" | "none";

/**
 * 证据的状态记号：
 * - 篡改/签名异常或存在未解决反驳：一律标红 ▲，绝不标绿；
 * - 已失效：一律虚线圈 ◌，不能再读成当前有效；
 * - 明确没通过（fail）：标红 ▲，即使未附工具运行记录也不能掩盖失败；
 * - 来源未经宿主核验的 pass：降级为虚线圈 ◌，不能读成已验证通过。
 */
export function evidenceMark(
  e: Pick<
    BoardEvidence,
    "verdict" | "stale" | "integrity" | "signerTrust" | "openDefeaters" | "sourceUnverified"
  >,
): EvidenceMark {
  if (e.integrity === "altered" || e.signerTrust === "tampered") return "fail";
  if ((e.openDefeaters?.length ?? 0) > 0) return "fail";
  if (e.stale) return "none";
  if (e.verdict === "fail") return "fail";
  if (e.sourceUnverified) return "none";
  return e.verdict === "pass" ? "pass" : "none";
}

/** Ed25519 签名信任等级的人话 */
export const SIGNER_TRUST_LABEL: Record<SignerTrust, string> = {
  verifiedLocal: "本机 Ed25519 签名验证",
  verifiedTrustedPeer: "可信协作者 Ed25519 签名",
  verifiedExternalKey: "其他设备 Ed25519 签名（未固定信任）",
  legacyBeforeMarks: "历史旧记录（无签名）",
  tampered: "签名或内容异常，不可信",
};

export const signerTrustLabel = (trust: SignerTrust): string => SIGNER_TRUST_LABEL[trust];

/** 完整性非 sound 时的提示 */
export function integrityWarning(integrity: string | undefined): string | null {
  if (!integrity || integrity === "sound") return null;
  return (
    {
      altered: "记录可能被外部改动或伪造，不可信",
      beforeMarks: "旧版本记录（签名启用前），无法核对是否被改过",
      otherKey: "由其他设备签名，本机尚未核对",
      newer: "由更新版本的 NextEDA 写入",
    }[integrity] ?? `记录完整性异常（${integrity}）`
  );
}

/** 需求追踪矩阵（RTM）的状态与记号 */
export const rtmStatusLabel = (status: BoardRequirementRow["status"]): string =>
  ({ verified: "已验证", defeated: "存在反驳", stale: "已失效", unverified: "待验证" })[status];

export const rtmMark = (status: BoardRequirementRow["status"]): EvidenceMark =>
  status === "verified" ? "pass" : status === "defeated" ? "fail" : "none";

/** 独立评审结论的人话 */
export function reviewLabel(review: BoardEvidenceReview): string {
  const outcome =
    {
      no_issues: "未发现问题",
      issues_found: "发现问题",
      incomplete: "评审未完成",
    }[review.outcome] ?? review.outcome;
  const prefix = review.independent ? "独立评审" : "评审";
  const who = [review.role, review.model].filter(Boolean).join(" / ");
  return who ? `${prefix}（${who}）：${outcome}` : `${prefix}：${outcome}`;
}

/** 原始插件输出文件缺失或改动时的提示 */
export function originalsWarning(originals: BoardEvidenceOriginals | undefined): string | null {
  if (!originals || originals.state === "kept") return null;
  if (originals.note) return originals.note;
  const parts: string[] = [];
  if (originals.missing.length > 0) parts.push(`原始文件已缺失：${originals.missing.join("、")}`);
  if (originals.changed.length > 0) parts.push(`原始文件已改动：${originals.changed.join("、")}`);
  return parts.join("；") || "原始文件状态异常";
}

/** 按 DAG 拓扑重检顺序拼出给助手的一键重检指令 */
export function buildRecheckPrompt(steps: readonly BoardRecheckStep[]): string {
  const ordered = steps
    .map((step, idx) => {
      const inputs = step.staleInputs.length > 0 ? `（变更输入：${step.staleInputs.join("、")}）` : "";
      return `${idx + 1}. ${step.tool}${inputs}`;
    })
    .join("；");
  return `请按以下拓扑依赖顺序重新执行失效检查，并在完成后用 workspace_record_evidence 记录新结论（通过 supersedes 替代旧的失效结论）：${ordered}。`;
}

/** 清单里的签名状态：不把 `unsigned` 之类的英文原样给人看 */
export const signatureLabel = (status: string) =>
  ({ "unsigned-local": "本机自带，未签名", unsigned: "未签名", official: "官方签名" })[status] ??
  "签名状态未知";
export const kindLabel = (kind: string) =>
  kind === "process" ? "功能插件" : kind === "pack" ? "知识包" : "插件";
