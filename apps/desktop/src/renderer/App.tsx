import { type ReactNode, useEffect, useState } from "react";
import type { CoreVersion } from "../shared/bridge";
import styles from "./App.module.css";
import { ErrorBoundary } from "./ErrorBoundary";
import { Mark, type MarkKind } from "./Mark";
import { Conversation } from "./session/Conversation";
import { useSession } from "./session/store";
import { TitleBar, ViewTabs } from "./shell/TitleBar";
import { VerificationPage } from "./verification/Page";

export type View = "conversation" | "verification";
const VIEWS = [
  ["conversation", "对话"],
  ["verification", "核验"],
] as const;

export function App() {
  const [view, setView] = useState<View>("conversation");
  return (
    <AppFrame view={view} onSelect={setView}>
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
    </AppFrame>
  );
}

/** 应用的外框：顶栏（标志、视图切换、核心状态）加主区。开发态样例也用它，截图和真应用是同一个壳 */
export function AppFrame({
  view,
  onSelect,
  children,
}: {
  view: View;
  onSelect: (view: View) => void;
  children: ReactNode;
}) {
  return (
    <div className={styles.shell}>
      <TitleBar>
        <ViewTabs views={VIEWS} current={view} onSelect={onSelect} />
        <CoreStatus />
      </TitleBar>
      <main className={styles.main}>{children}</main>
    </div>
  );
}

// 连上 ●、没连上 ▲、还在问 ◌。启动时探到的版本之后，会话断开时跟着变 ▲，重新连上再回到 ●
function CoreStatus() {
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

  if (closed !== null) return <Status mark="fail" text={closed} />;
  if (core === null) return <Status mark="none" text="正在问核心版本…" />;
  if (core.ok) return <Status mark="pass" text={`核心 ${core.version}`} />;
  return <Status mark="fail" text={`核心没连上：${core.reason}`} />;
}

function Status({ mark, text }: { mark: MarkKind; text: string }) {
  return (
    <span role="status" className={styles.status} title={text}>
      <Mark kind={mark} />
      <span className={styles.statusText}>{text}</span>
    </span>
  );
}
