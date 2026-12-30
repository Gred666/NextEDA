import { useState } from "react";
import type { BoardEvidence, BoardSnapshot, CheckRun } from "../../shared/agent-protocol";
import {
  evidenceMark,
  logProblem,
  objectLabel,
  requirementState,
  reviewLabel,
  sourceLabel,
  staleReason,
  verdictLabel,
} from "../board/labels";
import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import { useSheetFocus } from "../sheet/focus";
import { splitRefs } from "../sheet/refs";
import { checkRows, current, requirementSummary } from "./rows";
import styles from "./Stage.module.css";

type Listed = Pick<BoardSnapshot, "evidence" | "requirements" | "logProblems">;
const NOTHING: Listed = { evidence: [], requirements: [], logProblems: [] };

/** 检查页右边的清单：记录有没有被动过、每条需求满足没有、记下的结论（点一条，图上标出对应器件）、各项检查跑过没有 */
export function Checks({
  board,
  runs,
  onRedo,
}: {
  board: Listed | null;
  runs: CheckRun[];
  onRedo?: (() => void) | undefined;
}) {
  const { evidence, requirements, logProblems } = board ?? NOTHING;
  const [showArchived, setShowArchived] = useState(false);
  const active = current(evidence);
  const archived = evidence.filter((e) => e.archived);
  // 没确认是谁签的，每条结论上已经写了要怎么办
  const problems = [...new Set(logProblems)].map(logProblem).filter((p) => !p.unconfirmed);
  const bad = problems.filter((p) => p.bad);
  const other = problems.filter((p) => !p.bad);
  return (
    <div className={styles.finds}>
      {bad.length > 0 && (
        <div className={styles.integrityAlert} role="alert">
          <Mark kind="fail" />
          <div>
            <p className={styles.subject}>检查记录被动过，下面的结论要重新核</p>
            {bad.map((p) => (
              <p key={p.text} className={styles.alertLine}>
                {p.text}
              </p>
            ))}
          </div>
        </div>
      )}
      {other.map((p) => (
        <p key={p.text} className={styles.sectionNote}>
          {p.text}
        </p>
      ))}

      {requirements.length > 0 && (
        <section className={styles.section} aria-labelledby="requirements-title">
          <div className={styles.sectionHead}>
            <h2 id="requirements-title">需求</h2>
            <span className={styles.sectionSummary}>{requirementSummary(requirements)}</span>
          </div>
          <ul>
            {requirements.map((r) => {
              const { mark, text } = requirementState(r.state);
              return (
                <li key={r.number} className={styles.find}>
                  <Mark kind={mark} />
                  <span>
                    <span className={styles.subject}>
                      {r.number} {r.title}
                    </span>
                    <span className={styles.meta}>
                      {text}
                      {r.disputed && "，有分歧，也有检查说满足"}
                      {r.evidenceIds.length > 0 && `（第 ${r.evidenceIds.join("、")} 条）`}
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
            {onRedo && active.some((e) => e.stale) && (
              <button type="button" className={styles.recheckAction} onClick={onRedo}>
                重做过期的检查
              </button>
            )}
          </div>
          <Findings evidence={active} />
          {archived.length > 0 && (
            <>
              <button
                type="button"
                className={styles.textToggle}
                aria-expanded={showArchived}
                onClick={() => setShowArchived(!showArchived)}
              >
                {showArchived ? "收起" : "看"}已经代替或作废的 {archived.length} 条
              </button>
              {showArchived && <Findings evidence={archived} />}
            </>
          )}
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

function Findings({ evidence }: { evidence: BoardEvidence[] }) {
  const known = useSheetFocus((s) => s.refs);
  const drawn = useSheetFocus((s) => s.drawn);
  const focus = useSheetFocus((s) => s.focus);
  const show = useSheetFocus((s) => s.show);
  // 几条结论可能说的是同一个器件：只有点过的那条算按下
  const [chosen, setChosen] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  return (
    <ul>
      {evidence.map((e) => {
        const refs = [
          ...new Set(splitRefs(e.subject, known).flatMap((p) => (typeof p === "string" ? [] : [p.ref]))),
        ];
        // 只能标出现在这张图上有的；另一面才有的照实说
        const shown = refs.filter((r) => drawn.some((d) => d.ref === r));
        const picked = e.key === chosen && shown.join() === focus.join();
        const body = <Finding e={e} missing={refs.filter((r) => !shown.includes(r))} />;
        const details = detailsOf(e);
        return (
          <li key={e.key}>
            <div className={styles.findRow}>
              {shown.length > 0 ? (
                <button
                  type="button"
                  className={styles.find}
                  aria-pressed={picked}
                  onClick={() => {
                    setChosen(picked ? null : e.key);
                    show(picked ? [] : shown, true);
                  }}
                >
                  {body}
                </button>
              ) : (
                <div className={styles.find}>{body}</div>
              )}
              {details.length > 0 && (
                <button
                  type="button"
                  className={styles.detailToggle}
                  aria-expanded={open === e.key}
                  aria-label={`第 ${e.id} 条的依据`}
                  title="依据"
                  onClick={() => setOpen(open === e.key ? null : e.key)}
                >
                  <Icon glyph={chevronRight} size={16} decorative />
                </button>
              )}
            </div>
            {open === e.key && (
              <div className={styles.evidenceDetail}>
                {details.map((line) => (
                  <p key={line} className={styles.detailLine}>
                    {line}
                  </p>
                ))}
              </div>
            )}
          </li>
        );
      })}
    </ul>
  );
}

function Finding({ e, missing }: { e: BoardEvidence; missing: string[] }) {
  return (
    <>
      <Mark kind={evidenceMark(e)} />
      <span>
        <span className={styles.subject}>{e.subject}</span>
        <span className={styles.meta}>
          第 {e.id} 条 · {verdictLabel(e.verdict)} · {sourceLabel(e)}
        </span>
        {e.reference && <span className={styles.meta}>依据：{e.reference}</span>}
        {missing.length > 0 && <span className={styles.meta}>现在这张图上没有 {missing.join("、")}</span>}
        {e.sourceUnverified && !e.stale && (
          <span className={styles.stale}>没有对应的检查记录，不能当成核过</span>
        )}
        {e.integrity === "unconfirmed" && e.signer && (
          <span className={styles.stale}>
            先不算数。密钥编号 {e.signer.keyId}，和对方核对过，再让助手确认这个签名
          </span>
        )}
        {e.fromEarlierDesign && !e.stale && (
          <span className={styles.stale}>是在改版之前的样机上量的，现在的设计要重新量</span>
        )}
        {e.archived ? (
          <span className={styles.stale}>{staleReason(e.archived)}</span>
        ) : (
          e.stale && (
            <span className={styles.stale}>
              已失效：{e.staleReasons.map(staleReason).join("；") || "绑定的文件变了"}
            </span>
          )
        )}
      </span>
    </>
  );
}

/** 点开才看的：谁签的、量了多少、手册原文、谁复核过 */
function detailsOf(e: BoardEvidence): string[] {
  return [
    ...(e.dependsOn ? [`关系到：${e.dependsOn.map(objectLabel).join("、")}`] : []),
    ...(e.instrument || e.reading ? [`实测：${[e.instrument, e.reading].filter(Boolean).join("，")}`] : []),
    ...(e.quotes ?? []).map((q) => `手册${q.page ? `第 ${q.page} 页` : ""}原文：${q.text}`),
    ...(e.review ? [reviewLabel(e.review)] : []),
    ...(e.madeAgain ? ["设计改过，但重新导出的内容和当时查的一样，所以还有效"] : []),
    ...(e.signer?.name ? [`${e.signer.name} 签的（密钥编号 ${e.signer.keyId}）`] : []),
    ...(e.integrity === "beforeMarks" ? ["是旧版记的，没有签名，看不出有没有改过"] : []),
    ...(e.originalsNote ? [e.originalsNote] : []),
  ];
}
