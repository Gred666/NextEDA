import { useEffect, useRef } from "react";
import styles from "../project/Project.module.css";

/** 不跑了：以后接不上，先问一次 */
export function StopAsk({ onAnswer }: { onAnswer: (stop: boolean) => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    if (el && !el.open) el.showModal();
  }, []);
  return (
    <dialog
      ref={dialog}
      className={styles.dialog}
      aria-labelledby="flow-stop-title"
      aria-describedby="flow-stop-body"
      onCancel={(e) => {
        e.preventDefault();
        onAnswer(false);
      }}
    >
      <div className={styles.dialogForm}>
        <h2 id="flow-stop-title" className={styles.dialogTitle}>
          这一次不跑了？
        </h2>
        <p id="flow-stop-body" className={styles.dialogBody}>
          已经写进工程的改动留着，这一次以后不能再接着跑。只是想先停一会儿，用「停一下」。
        </p>
        <div className={styles.actions}>
          <button type="button" className={styles.text} onClick={() => onAnswer(false)}>
            先留着
          </button>
          <button type="button" className={styles.solid} onClick={() => onAnswer(true)}>
            不跑了
          </button>
        </div>
      </div>
    </dialog>
  );
}
