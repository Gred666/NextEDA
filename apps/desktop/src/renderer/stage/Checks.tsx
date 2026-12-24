import { useState } from "react";
import type { BoardEvidence, CheckRun } from "../../shared/agent-protocol";
import { evidenceMark, sourceLabel, staleReason, verdictLabel } from "../board/labels";
import { Mark } from "../Mark";
import { useSheetFocus } from "../sheet/focus";
import { splitRefs } from "../sheet/refs";
import { checkRows } from "./rows";
import styles from "./Stage.module.css";

/** 检查页右边的清单：记下的结论（点一条，图上标出对应器件）和各项检查跑过没有 */
export function Checks({
  evidence,
  runs,
  onRunAll,
}: {
  evidence: BoardEvidence[];
  runs: CheckRun[];
  /** 现在不能发话时没有 */
  onRunAll: (() => void) | undefined;
}) {
  const known = useSheetFocus((s) => s.refs);
  const drawn = useSheetFocus((s) => s.drawn);
  const focus = useSheetFocus((s) => s.focus);
  const show = useSheetFocus((s) => s.show);
  // 几条结论可能说的是同一个器件：只有点过的那条算按下
  const [chosen, setChosen] = useState<number | null>(null);
  const rows = checkRows(runs);
  // 有问题的排前面
  const ran = rows.filter((r) => r.ran).sort((a, b) => Number(b.mark === "fail") - Number(a.mark === "fail"));
  const rest = rows.filter((r) => !r.ran).map((r) => r.name);
  return (
    <div className={styles.finds}>
      {evidence.length > 0 && (
        <section aria-labelledby="findings-title">
          <h2 id="findings-title">结论</h2>
          <ul>
            {evidence.map((e) => {
              const refs = [
                ...new Set(
                  splitRefs(e.subject, known).flatMap((p) => (typeof p === "string" ? [] : [p.ref])),
                ),
              ];
              // 只能标出现在这张图上有的；另一面才有的照实说
              const shown = refs.filter((r) => drawn.some((d) => d.ref === r));
              const picked = e.id === chosen && shown.join() === focus.join();
              const body = (
                <>
                  <Mark kind={evidenceMark(e)} />
                  <span>
                    <span className={styles.subject}>{e.subject}</span>
                    <span className={styles.meta}>
                      {verdictLabel(e.verdict)} · {sourceLabel(e.source)}
                    </span>
                    {e.reference && <span className={styles.meta}>依据：{e.reference}</span>}
                    {refs.length > shown.length && (
                      <span className={styles.meta}>
                        现在这张图上没有 {refs.filter((r) => !shown.includes(r)).join("、")}
                      </span>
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
                <li key={e.id}>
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
                </li>
              );
            })}
          </ul>
        </section>
      )}
      <section aria-labelledby="runs-title">
        <h2 id="runs-title">检查</h2>
        {ran.length === 0 && (
          <div className={styles.none}>
            <p>打开项目后还没跑过检查。</p>
            <button type="button" className={styles.ask} disabled={!onRunAll} onClick={onRunAll}>
              全部检查一遍
            </button>
          </div>
        )}
        <ul>
          {ran.map((row) => (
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
        {rest.length > 0 && <p className={styles.rest}>没跑：{rest.join("、")}</p>}
      </section>
    </div>
  );
}
