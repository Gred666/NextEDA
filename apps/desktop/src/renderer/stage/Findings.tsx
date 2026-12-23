import type { CheckDetail } from "../../shared/agent-protocol";
import { Mark } from "../Mark";
import { useSheetFocus } from "../sheet/focus";
import { Technical } from "../Technical";
import styles from "./Stage.module.css";

/** 一项检查的逐条结果：没通过的在前，提醒其次；没查到的单独一组，用虚线记号 */
export function Findings({ detail }: { detail: CheckDetail }) {
  const drawn = useSheetFocus((s) => s.drawn);
  const show = useSheetFocus((s) => s.show);
  return (
    <div className={styles.results}>
      <Technical detail={detail.missing} />
      {detail.findings.length > 0 && (
        <ul>
          {detail.findings.map((f, n) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: 一次检查的结果，顺序不变
            <li key={n}>
              <details className={styles.result}>
                <summary>
                  <Mark kind={f.severity === "fail" && !detail.stale ? "fail" : "none"} />
                  <span>
                    {f.title}
                    {f.byModel && <span className={styles.meta}>模型判断</span>}
                  </span>
                </summary>
                {f.detail && <p>{f.detail}</p>}
                {f.fix && <p>改法：{f.fix}</p>}
                {f.nets.length > 0 && <p className={styles.meta}>网络 {f.nets.join("、")}</p>}
              </details>
              {f.refs.length > 0 && (
                <div className={styles.refs}>
                  {f.refs.map((ref) =>
                    drawn.some((d) => d.ref === ref) ? (
                      <button
                        key={ref}
                        type="button"
                        className={styles.ref}
                        onClick={() => show([ref], true)}
                      >
                        {ref}
                      </button>
                    ) : (
                      <span key={ref} className={styles.absent}>
                        {ref}
                      </span>
                    ),
                  )}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      {detail.unchecked.length > 0 && (
        <details className={styles.result}>
          <summary>
            <Mark kind="none" />
            <span>没查的 {detail.unchecked.length} 项</span>
          </summary>
          <ul>
            {detail.unchecked.map((u) => (
              <li key={u}>{u}</li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
