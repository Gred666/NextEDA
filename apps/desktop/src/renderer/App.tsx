import { useEffect, useState } from "react";
import type { CoreVersion } from "../shared/bridge";
import styles from "./App.module.css";
import { ErrorBoundary } from "./ErrorBoundary";
import { Mark, type MarkKind } from "./Mark";
import { Conversation } from "./session/Conversation";
import { useSession } from "./session/store";
import { VerificationPage } from "./verification/Page";

type View = "conversation" | "verification";
const VIEWS: [View, string][] = [
  ["conversation", "对话"],
  ["verification", "核验"],
];

export function App() {
  const [core, setCore] = useState<CoreVersion | null>(null);
  const closed = useSession((s) => s.closed);
  const [view, setView] = useState<View>("conversation");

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
        <nav aria-label="视图" className={styles.views}>
          {VIEWS.map(([key, label]) => (
            <button
              key={key}
              type="button"
              className={styles.view}
              aria-current={view === key ? "page" : undefined}
              onClick={() => setView(key)}
            >
              {label}
            </button>
          ))}
        </nav>
        <CoreStatus core={core} closed={closed} />
      </header>
      <main className={styles.main}>
        {/* 对话一直挂着：核心的事件由它订阅，切到核验页时不能丢 */}
        <div className={styles.page} hidden={view !== "conversation"}>
          <ErrorBoundary>
            <Conversation />
          </ErrorBoundary>
        </div>
        {view === "verification" && (
          <div className={styles.scroll}>
            <ErrorBoundary>
              <VerificationPage />
            </ErrorBoundary>
          </div>
        )}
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
