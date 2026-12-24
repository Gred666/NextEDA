import { Mark } from "../Mark";
import { Technical } from "../Technical";
import styles from "./Guide.module.css";
import type { GuideActionId, GuideStep } from "./steps";

/**
 * 对话里输入框上面的一行：只说现在卡住的那一件（design/设计.md 12.12）；首页不放。
 */
export function Guide({ steps, onAction }: { steps: GuideStep[]; onAction: (id: GuideActionId) => void }) {
  const shown = steps.filter((s) => !s.done).slice(0, 1);
  if (shown.length === 0) return null;
  return (
    <section className={styles.guide} aria-label="开始之前">
      <h2 className={styles.title}>开始之前</h2>
      <ol className={styles.list}>
        {shown.map((s) => (
          <li key={s.id} className={styles.step}>
            <Mark kind={s.mark === "none" ? "warn" : s.mark} />
            <div className={styles.body}>
              <p>
                <span className={styles.stepTitle}>{s.title}</span>
                <span className={styles.text}>{s.text}</span>
              </p>
              <Technical detail={s.detail} />
            </div>
            {s.actions.length > 0 && (
              <span className={styles.actions}>
                {s.actions.map((a, n) => (
                  <button
                    key={a.id}
                    type="button"
                    className={n > 0 ? styles.link : a.primary ? styles.solid : styles.outlined}
                    onClick={() => onAction(a.id)}
                  >
                    {a.label}
                  </button>
                ))}
              </span>
            )}
          </li>
        ))}
      </ol>
    </section>
  );
}
