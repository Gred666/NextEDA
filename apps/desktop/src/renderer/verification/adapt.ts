// 协议的生成类型 → 面板的视图模型（#84）。纯函数，不替核心下结论：结论、计数、能不能豁免都原样搬过来。
import {
  type Coverage,
  type CoverageRef,
  type Finding,
  type Gate,
  type ObjectRef,
  type ReportStanding,
  RpcErrorCode,
  type VerificationReport,
  type VerificationReportResult,
} from "../../protocol/generated";
import {
  type CoverageKey,
  type CoverageView,
  type FindingView,
  type GateView,
  type Named,
  type ObjectView,
  type PanelView,
  REPORT_SCOPE,
  type ReportView,
  type Standing,
} from "./model";

/** 协议只给包和规则的 ID，没有显示名；界面先显示 ID，协议加了名字再改这一处 */
const named = (id: string): Named => ({ id, name: id });

function coverageKey(ref: CoverageRef): CoverageKey {
  switch (ref.scope) {
    case "report":
      return { pack: REPORT_SCOPE };
    case "pack":
      return { pack: ref.packId };
    case "rule":
      return { pack: ref.packId, rule: ref.ruleId };
  }
}

function object(o: ObjectRef): ObjectView {
  const place = o.sheetOrLayer ?? null;
  return { key: `${o.adapterId}:${place ?? "?"}:${o.objectId}`, kind: o.kind, label: o.label, place };
}

function finding(f: Finding): FindingView {
  return {
    id: f.id,
    rule: { ...named(f.ruleId), version: f.ruleVersion },
    pack: named(f.packId),
    severity: f.severity,
    state: f.state,
    reason: f.reason,
    objects: f.objects.map(object),
    ...(f.measurement && { measure: f.measurement }),
    sources: { rule: f.ruleSources, fact: f.factSources },
    ...(f.baselineState && { baseline: f.baselineState }),
    blocksGate: f.blocksGate,
    waivable: f.waivable,
    ...(f.waiverBlockedReason && { waiverBlockedReason: f.waiverBlockedReason }),
  };
}

function coverage(c: Coverage): CoverageView {
  const key = coverageKey(c.ref);
  return {
    pack: key.pack === REPORT_SCOPE ? { id: REPORT_SCOPE, name: "整份报告" } : named(key.pack),
    ...(key.rule !== undefined && { rule: named(key.rule) }),
    status: c.status,
    required: c.required,
    reason: c.reason,
  };
}

// 面板只分放行和不能定稿；fail 和 insufficient 的区别由四组成员说明
function gate(g: Gate): GateView {
  return {
    verdict: g.verdict === "pass" ? "pass" : "blocked",
    unwaivedFailures: g.unwaivedFailures,
    gatingInsufficient: g.gatingInsufficient,
    coverageGaps: g.coverageGaps.map(coverageKey),
    requiredPacksDisabled: g.requiredPacksDisabled.map((p) => p.packId),
  };
}

function standing(s: ReportStanding): Standing {
  return s.kind === "current"
    ? { kind: "current" }
    : { kind: "historical", epoch: s.epoch, since: s.releasedAt };
}

function reportView(r: VerificationReport): ReportView {
  return {
    projectId: r.projectId,
    snapshotHash: r.snapshotHash,
    standing: standing(r.standing),
    gate: gate(r.gate),
    findings: r.findings.map(finding),
    coverage: r.coverage.map(coverage),
  };
}

/** `verification/report` 的结果：有报告，或核心说这一步不可用以及原因 */
export function resultView(result: VerificationReportResult): PanelView {
  if (result.status === "ready") return { kind: "ready", report: reportView(result.report) };
  const { reason, message } = result;
  return { kind: "unavailable", reason, ...(message && { message }) };
}

/** `project/current` 回 `null`：这条连接上没有绑定工程 */
export const NO_PROJECT: PanelView = { kind: "unavailable", reason: "noProject" };

/** 请求失败：`-32601` 是核心没接通这项功能；有别的错误码是核心拒绝了；没有错误码是连不上核心 */
export function failureView(failure: { reason: string; code?: number }): PanelView {
  if (failure.code === RpcErrorCode.METHOD_NOT_FOUND)
    return { kind: "error", cause: "notWired", detail: failure.reason };
  return {
    kind: "error",
    cause: failure.code === undefined ? "connection" : "failed",
    detail: failure.code === undefined ? failure.reason : `${failure.reason}（${failure.code}）`,
  };
}
