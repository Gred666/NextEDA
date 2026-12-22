import { Mark } from "../Mark";
import styles from "./Guide.module.css";
import type { GuideActionId, GuideStep } from "./steps";

/** 第一次使用的指引：还差哪几步，每步一句话和能点的下一步（design/设计.md 7.1.13） */
export function Guide({
  steps,
  onAction,
  compact,
}: {
  steps: GuideStep[];
  onAction: (id: GuideActionId) => void;
  /** 首页上：不成卡片、一步一行，让输入框和最近的项目当主角 */
  compact: boolean;
}) {
  if (steps.length === 0) return null;
  return (
    <section className={`${styles.guide} ${compact ? styles.compact : ""}`} aria-label="开始之前">
      <h2 className={styles.title}>开始之前</h2>
      <ol className={styles.list}>
        {steps.map((s) => (
          <li key={s.id} className={styles.step}>
            <Mark kind={s.mark} />
            <div className={styles.body}>
              <span className={styles.stepTitle}>{s.title}</span>
              <span className={styles.text}>{s.text}</span>
              {s.actions.length > 0 && (
                <span className={styles.actions}>
                  {s.actions.map((a) => (
                    <button
                      key={a.id}
                      type="button"
                      className={a.primary ? styles.solid : styles.outlined}
                      onClick={() => onAction(a.id)}
                    >
                      {a.label}
                    </button>
                  ))}
                </span>
              )}
            </div>
          </li>
        ))}
      </ol>
    </section>
  );
}
