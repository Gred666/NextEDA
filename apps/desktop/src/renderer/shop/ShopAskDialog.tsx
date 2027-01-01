import { useEffect, useRef } from "react";
import type { ShopAsk } from "../../shared/plugin-shop";
import projectStyles from "../project/Project.module.css";
import styles from "./Shop.module.css";

/** 装之前问一次：有什么用、会读什么、不会做什么、谁给它作保（design/设计.md 14.3 第 5 条） */
export function ShopAskDialog({ ask, onAnswer }: { ask: ShopAsk; onAnswer: (approved: boolean) => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    if (el && !el.open) el.showModal();
  }, []);
  return (
    <dialog
      ref={dialog}
      className={projectStyles.dialog}
      aria-labelledby="shop-ask-title"
      onCancel={(e) => {
        e.preventDefault();
        onAnswer(false);
      }}
    >
      <div className={projectStyles.dialogForm}>
        <h2 id="shop-ask-title" className={projectStyles.dialogTitle}>
          {ask.title}
        </h2>
        <p className={projectStyles.dialogBody}>{ask.description}</p>
        <dl className={styles.facts}>
          {ask.facts.map(({ label, lines }) => (
            <div key={label} className={styles.fact}>
              <dt>{label}</dt>
              {lines.map((line) => (
                <dd key={line}>{line}</dd>
              ))}
            </div>
          ))}
        </dl>
        <div className={projectStyles.actions}>
          <button type="button" className={projectStyles.text} onClick={() => onAnswer(false)}>
            取消
          </button>
          <button type="button" className={projectStyles.solid} onClick={() => onAnswer(true)}>
            {ask.agree}
          </button>
        </div>
      </div>
    </dialog>
  );
}
