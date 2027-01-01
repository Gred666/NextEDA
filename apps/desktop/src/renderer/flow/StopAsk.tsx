import { useEffect, useRef } from "react";
import { createPortal } from "react-dom";
import styles from "../project/Project.module.css";

/** 不跑了：以后接不上，先问一次 */
export function StopAsk({ onAnswer }: { onAnswer: (stop: boolean) => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    if (el && !el.open) el.showModal();
  }, []);
  // 先关上：焦点回到点开它的按钮，后面要挪焦点的才挪得动（开着的时候外面都点不到）
  const answer = (stop: boolean) => {
    dialog.current?.close();
    onAnswer(stop);
  };
  // 挂在最外面：流程页、确认卡会因为来了新图、助手要你决定而自己收起来，弹窗跟着看不见，却还挡着整个窗口
  return createPortal(
    <dialog
      ref={dialog}
      className={styles.dialog}
      aria-labelledby="flow-stop-title"
      aria-describedby="flow-stop-body"
      onCancel={(e) => {
        e.preventDefault();
        answer(false);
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
          <button type="button" className={styles.text} onClick={() => answer(false)}>
            先留着
          </button>
          <button type="button" className={styles.solid} onClick={() => answer(true)}>
            不跑了
          </button>
        </div>
      </div>
    </dialog>,
    document.body,
  );
}
