import styles from "./Chat.module.css";

/** 进行中：一个信号沿标志那对走线跑过去（样稿 331-layout）。减少动态效果时停在原地 */
export function Signal() {
  return (
    <svg className={styles.signal} viewBox="0 0 36 16" fill="none" aria-hidden="true" focusable="false">
      <path className={styles.trace} d="M1 9h13l4-4h17" />
      <path className={styles.trace} d="M1 13h14.6l4-4H35" />
      <path className={styles.run} d="M1 13h14.6l4-4H35" />
    </svg>
  );
}
