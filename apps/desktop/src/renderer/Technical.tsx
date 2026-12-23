import { useState } from "react";
import styles from "./Technical.module.css";

/** 错误的原话：默认收着，能复制 */
export function Technical({ detail }: { detail: string | undefined }) {
  const [copied, setCopied] = useState<boolean | null>(null);
  if (!detail) return null;
  return (
    <details className={styles.technical}>
      <summary>技术细节</summary>
      <pre>{detail}</pre>
      <button
        type="button"
        onClick={() =>
          navigator.clipboard.writeText(detail).then(
            () => setCopied(true),
            () => setCopied(false),
          )
        }
      >
        复制
      </button>
      <span role="status">{copied === null ? "" : copied ? "已复制" : "没复制成，请手动选中复制"}</span>
    </details>
  );
}
