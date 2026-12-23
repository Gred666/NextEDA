import type { CheckDetail, CheckFinding } from "../../shared/agent-protocol";
import { Mark } from "../Mark";
import { useSheetFocus } from "../sheet/focus";
import { Technical } from "../Technical";
import styles from "./Stage.module.css";

/** 一项检查的逐条结果：没通过的直接列出；提醒、没查到的各收成一行，没查的用虚线记号 */
export function Findings({ detail }: { detail: CheckDetail }) {
  const failed = detail.findings.filter((f) => f.severity === "fail");
  const warned = detail.findings.filter((f) => f.severity === "warn");
  return (
    <div className={styles.results}>
      <Technical detail={detail.missing} />
      <List findings={failed} stale={detail.stale} />
      {warned.length > 0 && (
        <details className={styles.result}>
          <summary>
            <Mark kind="none" />
            <span>提醒 {warned.length} 条</span>
          </summary>
          <List findings={warned} stale={detail.stale} />
        </details>
      )}
      {detail.unchecked.length > 0 && (
        <details className={styles.result}>
          <summary>
            <Mark kind="none" />
            <span>没查和待确认 {detail.unchecked.length} 项</span>
          </summary>
          <ul className={styles.unchecked}>
            {detail.unchecked.map((u) => (
              <li key={u}>{u}</li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

function List({ findings, stale }: { findings: CheckFinding[]; stale: boolean }) {
  const drawn = useSheetFocus((s) => s.drawn);
  const show = useSheetFocus((s) => s.show);
  if (findings.length === 0) return null;
  return (
    <ul>
      {findings.map((f, n) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: 一次检查的结果，顺序不变
        <li key={n}>
          <details className={styles.result}>
            <summary>
              <Mark kind={f.severity === "fail" && !stale ? "fail" : "none"} />
              <span>
                {f.title}
                {f.byModel && <span className={styles.meta}>模型判断</span>}
              </span>
            </summary>
            {f.detail && <p>{f.detail}</p>}
            {f.fix && <p>改法：{f.fix}</p>}
            {f.nets.length > 0 && <p>网络 {f.nets.join("、")}</p>}
            {f.refs.length > 0 && (
              <div className={styles.refs}>
                {f.refs.map((ref) =>
                  drawn.some((d) => d.ref === ref) ? (
                    <button key={ref} type="button" className={styles.ref} onClick={() => show([ref], true)}>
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
          </details>
        </li>
      ))}
    </ul>
  );
}
