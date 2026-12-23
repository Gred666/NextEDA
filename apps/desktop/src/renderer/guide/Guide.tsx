import type { SettingsView } from "../../shared/settings";
import { Mark } from "../Mark";
import { Technical } from "../Technical";
import styles from "./Guide.module.css";
import { KeySetup } from "./KeySetup";
import type { GuideActionId, GuideStep } from "./steps";

/**
 * 第一次使用的指引，输入框上面一行一件事（design/设计.md 12.12）。对话里只说现在卡住的那一件，
 * 首页把没做完的都列出来；做完的不占地方。
 */
export function Guide({
  steps,
  onAction,
  all,
  setup,
}: {
  steps: GuideStep[];
  /** 选厂商填密钥要用的设置和存好后的回调 */
  setup?: { view: SettingsView; onSaved: () => void } | undefined;
  onAction: (id: GuideActionId) => void;
  /** 首页：列出全部没做完的 */
  all: boolean;
}) {
  const todo = steps.filter((s) => !s.done);
  const shown = all ? todo : todo.slice(0, 1);
  if (shown.length === 0) return null;
  return (
    <section className={styles.guide} aria-label="开始之前">
      <h2 className={styles.title}>开始之前</h2>
      <ol className={styles.list}>
        {shown.map((s) => (
          <li key={s.id} className={styles.step}>
            <Mark kind={s.mark} />
            <div className={styles.body}>
              <p>
                <span className={styles.stepTitle}>{s.title}</span>
                <span className={styles.text}>{s.text}</span>
              </p>
              <Technical detail={s.detail} />
            </div>
            {s.actions.length > 0 && (
              <span className={styles.actions}>
                {/* 首页的「最近的项目」旁边已经有打开按钮，不放第二个 */}
                {s.actions
                  .filter((a) => !(all && a.id === "open-project"))
                  .map((a, n) => (
                    <button
                      key={a.id}
                      type="button"
                      // 选厂商时「用别的模型」是旁路，不抢眼
                      className={n > 0 || s.choose ? styles.link : a.primary ? styles.solid : styles.outlined}
                      onClick={() => onAction(a.id)}
                    >
                      {a.label}
                    </button>
                  ))}
              </span>
            )}
            {s.choose && setup && <KeySetup view={setup.view} onSaved={setup.onSaved} />}
          </li>
        ))}
      </ol>
    </section>
  );
}
