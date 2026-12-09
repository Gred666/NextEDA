import { useEffect, useState } from "react";
import type { CoreVersion } from "../shared/bridge";
import styles from "./App.module.css";
import { ErrorBoundary } from "./ErrorBoundary";
import { Mark, type MarkKind } from "./Mark";
import { Conversation } from "./session/Conversation";
import { useSession } from "./session/store";

export function App() {
  const [core, setCore] = useState<CoreVersion | null>(null);
  const closed = useSession((s) => s.closed);

  useEffect(() => {
    // 卸载后晚到的结果丢掉
    let alive = true;
    window.nexteda.coreVersion().then(
      (v) => alive && setCore(v),
      (err: unknown) => alive && setCore({ ok: false, reason: `主进程没回应：${String(err)}` }),
    );
    return () => {
      alive = false;
    };
  }, []);

  return (
    <div className={styles.shell}>
      <header className={styles.bar}>
        <span className={styles.name}>NextEDA</span>
        <CoreStatus core={core} closed={closed} />
      </header>
      <main className={styles.main}>
        <ErrorBoundary>
          <Conversation />
        </ErrorBoundary>
      </main>
    </div>
  );
}

// 连上 ●、没连上 ▲、还在问 ○（虚线）。启动时探到的版本之后，会话断开时跟着变 ▲，重新连上再回到 ●
function CoreStatus({ core, closed }: { core: CoreVersion | null; closed: string | null }) {
  if (closed !== null) return <Status mark="fail" text={closed} />;
  if (core === null) return <Status mark="none" text="正在问核心版本…" />;
  if (core.ok) return <Status mark="pass" text={`核心 ${core.version}`} />;
  return <Status mark="fail" text={`核心没连上：${core.reason}`} />;
}

function Status({ mark, text }: { mark: MarkKind; text: string }) {
  return (
    <span role="status" className={styles.status}>
      <Mark kind={mark} />
      {text}
    </span>
  );
}
