import { useState } from "react";
import type {
  BoardEvidence,
  BoardRecheckStep,
  BoardRequirementRow,
  BoardStatus,
  CheckRun,
} from "../../shared/agent-protocol";
import {
  buildRecheckPrompt,
  evidenceMark,
  integrityWarning,
  originalsWarning,
  reviewLabel,
  rtmMark,
  rtmStatusLabel,
  signerTrustLabel,
  sourceLabel,
  staleReason,
  verdictLabel,
} from "../board/labels";
import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import { useSheetFocus } from "../sheet/focus";
import { splitRefs } from "../sheet/refs";
import { checkRows, hasEvidenceDetail, isActiveEvidence } from "./rows";
import styles from "./Stage.module.css";

/** 检查页右边的清单：篡改告警、需求覆盖（RTM）、记下的结论（支持展开溯源详情和点选器件）、建议重检顺序和检查记录 */
export function Checks({
  evidence,
  runs,
  status,
  logProblems,
  requirements,
  recheckSteps,
  onRecheck,
  recheckDisabled,
}: {
  evidence: BoardEvidence[];
  runs: CheckRun[];
  status?: BoardStatus;
  logProblems?: readonly string[];
  requirements?: readonly BoardRequirementRow[];
  recheckSteps?: readonly BoardRecheckStep[];
  onRecheck?: (prompt: string) => void;
  recheckDisabled?: boolean;
}) {
  const known = useSheetFocus((s) => s.refs);
  const drawn = useSheetFocus((s) => s.drawn);
  const focus = useSheetFocus((s) => s.focus);
  const show = useSheetFocus((s) => s.show);
  // 几条结论可能说的是同一个器件：只有点过的那条算按下
  const [chosen, setChosen] = useState<number | null>(null);
  // 原地展开查看溯源/签名/手册/实测详情，一次只开一条（design/设计.md 12.14）
  const [expanded, setExpanded] = useState<number | null>(null);
  const [showArchived, setShowArchived] = useState(false);

  const tampered = status?.tamperedNodesCount ?? 0;
  const problems = logProblems ?? status?.logProblems ?? [];
  const hasIntegrityAlert = tampered > 0 || problems.length > 0;

  const active = evidence.filter(isActiveEvidence);
  const archived = evidence.filter((e) => !isActiveEvidence(e));
  const visibleEvidence = showArchived ? [...active, ...archived] : active;

  const rtmSummary =
    requirements && requirements.length > 0
      ? [
          `已验证 ${requirements.filter((r) => r.status === "verified").length}/${requirements.length}`,
          requirements.some((r) => r.status === "defeated") &&
            `${requirements.filter((r) => r.status === "defeated").length} 项存在反驳`,
          requirements.some((r) => r.status === "stale") &&
            `${requirements.filter((r) => r.status === "stale").length} 项已失效`,
        ]
          .filter(Boolean)
          .join(" · ")
      : null;

  return (
    <div className={styles.finds}>
      {hasIntegrityAlert && (
        <div className={styles.integrityAlert} role="alert">
          <Mark kind="fail" />
          <div>
            <p className={styles.subject}>发现证据签名或日志异常</p>
            {tampered > 0 && (
              <p className={styles.alertLine}>
                有 {tampered} 个证据节点未通过 SHA-256 或 Ed25519 签名校验，相关结论不可信。
              </p>
            )}
            {problems.map((problem) => (
              <p key={problem} className={styles.alertLine}>
                {problem}
              </p>
            ))}
          </div>
        </div>
      )}

      {requirements && requirements.length > 0 && (
        <section className={styles.section} aria-labelledby="rtm-title">
          <div className={styles.sectionHead}>
            <h2 id="rtm-title">需求覆盖</h2>
            {rtmSummary && <span className={styles.sectionSummary}>{rtmSummary}</span>}
          </div>
          <ul>
            {requirements.map((row) => {
              const counts = [
                row.activePassCount > 0 && `${row.activePassCount} 条通过`,
                row.staleSupportCount > 0 && `${row.staleSupportCount} 条失效`,
              ]
                .filter(Boolean)
                .join(" · ");
              return (
                <li key={row.requirementId} className={styles.find}>
                  <Mark kind={rtmMark(row.status)} />
                  <span>
                    <span className={styles.subject}>[{row.requirementId}]</span>
                    <span className={row.status === "defeated" ? styles.danger : styles.meta}>
                      {rtmStatusLabel(row.status)}
                      {counts ? ` · ${counts}` : ""}
                      {row.openDefeaterCount > 0 ? ` · ${row.openDefeaterCount} 条反驳` : ""}
                    </span>
                  </span>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {evidence.length > 0 && (
        <section className={styles.section} aria-labelledby="findings-title">
          <div className={styles.sectionHead}>
            <h2 id="findings-title">结论</h2>
            {archived.length > 0 && (
              <button
                type="button"
                className={styles.textToggle}
                aria-expanded={showArchived}
                onClick={() => setShowArchived((v) => !v)}
              >
                {showArchived ? "隐藏已替代历史" : `显示已替代历史（${archived.length}）`}
              </button>
            )}
          </div>
          {visibleEvidence.length === 0 ? (
            <p className={styles.sectionNote}>当前没有活动结论，其余均为已替代或已放弃工作副本的历史记录。</p>
          ) : (
            <ul>
              {visibleEvidence.map((e) => {
                const refs = [
                  ...new Set(
                    splitRefs(e.subject, known).flatMap((p) => (typeof p === "string" ? [] : [p.ref])),
                  ),
                ];
                // 只能标出现在这张图上有的；另一面才有的照实说
                const shown = refs.filter((r) => drawn.some((d) => d.ref === r));
                const picked = e.id === chosen && shown.join() === focus.join();
                const canExpand = hasEvidenceDetail(e);
                const open = expanded === e.id;
                const isArchived = !isActiveEvidence(e);
                const body = (
                  <>
                    <Mark kind={evidenceMark(e)} />
                    <span>
                      <span className={styles.subject}>{e.subject}</span>
                      <span className={styles.meta}>
                        {verdictLabel(e.verdict)} · {sourceLabel(e.source)}
                        {e.superseded ? " · 已替代" : e.discardedWorkcopy ? " · 已放弃工作副本" : ""}
                      </span>
                      {e.reference && <span className={styles.meta}>依据：{e.reference}</span>}
                      {refs.length > shown.length && (
                        <span className={styles.meta}>
                          现在这张图上没有 {refs.filter((r) => !shown.includes(r)).join("、")}
                        </span>
                      )}
                      {(e.openDefeaters?.length ?? 0) > 0 && (
                        <span className={styles.danger}>
                          存在 {e.openDefeaters?.length} 条未解决反驳，需复核或豁免
                        </span>
                      )}
                      {(e.integrity === "altered" || e.signerTrust === "tampered") && (
                        <span className={styles.danger}>签名或内容校验未通过，不可信</span>
                      )}
                      {e.stale && (
                        <span className={styles.stale}>
                          已失效：{e.staleReasons.map(staleReason).join("；") || "绑定的文件变了"}
                        </span>
                      )}
                    </span>
                  </>
                );
                return (
                  <li key={e.id} className={isArchived ? styles.archivedItem : undefined}>
                    <div className={styles.findRow}>
                      {shown.length > 0 ? (
                        <button
                          type="button"
                          className={styles.find}
                          aria-pressed={picked}
                          onClick={() => {
                            setChosen(picked ? null : e.id);
                            show(picked ? [] : shown, true);
                          }}
                        >
                          {body}
                        </button>
                      ) : (
                        <div className={styles.find}>{body}</div>
                      )}
                      {canExpand && (
                        <button
                          type="button"
                          className={styles.detailToggle}
                          aria-expanded={open}
                          aria-label={`第 ${e.id} 条溯源详情`}
                          title="溯源详情"
                          onClick={() => setExpanded(open ? null : e.id)}
                        >
                          <Icon glyph={chevronRight} size={16} decorative />
                        </button>
                      )}
                    </div>
                    {open && <EvidenceDetail item={e} />}
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      )}

      {recheckSteps && recheckSteps.length > 0 && (
        <section className={styles.section} aria-labelledby="recheck-title">
          <div className={styles.sectionHead}>
            <h2 id="recheck-title">建议重检顺序</h2>
            <span className={styles.sectionActions}>
              <span className={styles.sectionSummary}>共 {recheckSteps.length} 步</span>
              {onRecheck && (
                <button
                  type="button"
                  className={styles.recheckAction}
                  disabled={recheckDisabled}
                  title={
                    recheckDisabled ? "助手未就绪或正在回复，暂时不能发起重检" : "让助手按依赖顺序重新检查"
                  }
                  onClick={() => onRecheck(buildRecheckPrompt(recheckSteps))}
                >
                  按序重检
                </button>
              )}
            </span>
          </div>
          <ol className={styles.recheckList}>
            {recheckSteps.map((step) => (
              <li key={`${step.depth}-${step.pluginId}-${step.tool}`} className={styles.recheckStep}>
                <span className={styles.stepIndex}>第 {step.depth + 1} 步</span>
                <span>
                  <span className={styles.subject}>{step.tool}</span>
                  {step.staleInputs.length > 0 && (
                    <span className={styles.meta}>变更输入：{step.staleInputs.join("、")}</span>
                  )}
                  <span className={styles.meta}>影响 {step.affectedClaims.length} 条结论</span>
                </span>
              </li>
            ))}
          </ol>
        </section>
      )}

      <section className={styles.section} aria-labelledby="runs-title">
        <h2 id="runs-title">这次打开项目后跑过的检查</h2>
        <ul>
          {checkRows(runs).map((row) => (
            <li key={row.id} className={styles.find}>
              <Mark kind={row.mark} />
              <span>
                <span className={styles.subject}>{row.name}</span>
                <span className={styles.meta}>{row.result}</span>
                <span className={styles.meta}>{row.by}</span>
              </span>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}

function EvidenceDetail({ item }: { item: BoardEvidence }) {
  const integrityNote = integrityWarning(item.integrity);
  const origNote = originalsWarning(item.originals);
  return (
    <div className={styles.evidenceDetail}>
      {item.signerTrust && (
        <p className={item.signerTrust === "tampered" ? styles.danger : styles.detailLine}>
          签名：{signerTrustLabel(item.signerTrust)}
          {item.nodeId && <code className={styles.monoId}>{item.nodeId.slice(0, 12)}</code>}
        </p>
      )}
      {!item.signerTrust && item.nodeId && (
        <p className={styles.detailLine}>
          节点：<code className={styles.monoId}>{item.nodeId.slice(0, 12)}</code>
        </p>
      )}
      {integrityNote && (
        <p className={item.integrity === "altered" ? styles.danger : styles.stale}>{integrityNote}</p>
      )}
      {item.sourceUnverified && (
        <p className={styles.stale}>宿主未见到对应的插件调用或手册原页记录，不能按已验证处理。</p>
      )}
      {origNote && <p className={styles.stale}>{origNote}</p>}
      {item.openDefeaters && item.openDefeaters.length > 0 && (
        <p className={styles.danger}>
          反驳节点：{item.openDefeaters.map((id) => id.slice(0, 12)).join("、")}
        </p>
      )}
      {(item.instrument || item.reading) && (
        <p className={styles.detailLine}>
          实测：{[item.instrument, item.reading].filter(Boolean).join(" · ")}
        </p>
      )}
      {item.confirmedVia && <p className={styles.detailLine}>人工确认渠道：{item.confirmedVia}</p>}
      {item.review && <p className={styles.detailLine}>{reviewLabel(item.review)}</p>}
      {item.dependsOn && item.dependsOn.length > 0 && (
        <p className={styles.detailLine}>依赖对象：{item.dependsOn.join("、")}</p>
      )}
      {item.filesChangedObjectsUnchanged && item.filesChangedObjectsUnchanged.length > 0 && (
        <p className={styles.detailLine}>
          早期截断：源文件 {item.filesChangedObjectsUnchanged.join("、")} 已改动，但所依赖切分未变
        </p>
      )}
      {item.quotes && item.quotes.length > 0 && (
        <div className={styles.quotes}>
          <p className={styles.detailLabel}>器件手册原文核验</p>
          {item.quotes.map((q) => (
            <blockquote key={`${q.datasheet}-${q.page}-${q.text.slice(0, 24)}`} className={styles.quote}>
              <span className={styles.meta}>
                第 {q.page} 页{q.datasheet ? ` · ${q.datasheet.slice(0, 12)}` : ""}
              </span>
              <span>{q.text}</span>
            </blockquote>
          ))}
        </div>
      )}
    </div>
  );
}
