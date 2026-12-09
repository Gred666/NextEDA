// 核验页：进入时向核心查一次，结果交给面板。面板只认视图模型，这里只管查询和重查。
import { useEffect } from "react";
import { Mark } from "../Mark";
import { VerificationPanel } from "./Panel";
import styles from "./Panel.module.css";
import { query, useVerification } from "./store";

export function VerificationPage() {
  const bridge = window.nexteda.verification;
  const view = useVerification((s) => s.view);

  useEffect(() => {
    void query(bridge);
  }, [bridge]);

  if (view === null)
    return (
      <section aria-label="核验结果" className={styles.panel}>
        <p role="status" className={styles.notice}>
          <Mark kind="progress" />
          正在向核心查询…
        </p>
      </section>
    );
  return <VerificationPanel view={view} nav={{ onRetry: () => void query(bridge) }} />;
}
